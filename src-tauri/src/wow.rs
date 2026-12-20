//! Finding World of Warcraft on this computer, and the wowfah Ledger addon's saved file inside it.
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const SAVED_FILE: &str = "WowfahLedger.lua";
pub const ADDON_DIR: &str = "WowfahLedger";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SavedFile {
    pub account: String,
    pub path: String,
    pub modified: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Install {
    /// The game version folder, for example `...\World of Warcraft\_forever_`.
    pub path: String,
    pub flavour: String,
    pub files: Vec<SavedFile>,
    pub addon_version: Option<String>,
}

fn is_dir(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

fn stamp(p: &Path) -> Option<(u64, u64)> {
    // the file itself, never what a link of that name points at: only the addon's own saved file is ever read
    let m = fs::symlink_metadata(p).ok()?;
    if !m.is_file() {
        return None;
    }
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((t, m.len()))
}

/// Saved files under one game version folder: `WTF/Account/<account>/SavedVariables/WowfahLedger.lua`.
pub fn saved_files(flavour_dir: &Path) -> Vec<SavedFile> {
    let mut out = Vec::new();
    let accounts = flavour_dir.join("WTF").join("Account");
    if let Ok(entries) = fs::read_dir(&accounts) {
        for e in entries.flatten() {
            let file = e.path().join("SavedVariables").join(SAVED_FILE);
            if let Some((modified, size)) = stamp(&file) {
                out.push(SavedFile {
                    account: e.file_name().to_string_lossy().into_owned(),
                    path: file.to_string_lossy().into_owned(),
                    modified,
                    size,
                });
            }
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    out
}

/// The addon's version from its .toc file, if the addon is installed in this game version.
pub fn addon_version(flavour_dir: &Path) -> Option<String> {
    let toc = flavour_dir.join("Interface").join("AddOns").join(ADDON_DIR).join("WowfahLedger.toc");
    let text = fs::read_to_string(toc).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("## Version:"))
        .map(|v| v.trim().to_string())
}

fn looks_like_flavour(p: &Path) -> bool {
    is_dir(&p.join("WTF")) || is_dir(&p.join("Interface"))
}

fn flavour_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Is this the WoW Forever version folder? Blizzard names it `_forever_`; older notes say `forever`.
pub fn is_forever(name: &str) -> bool {
    name.to_lowercase().contains("forever")
}

/// Game version folders at or under a folder the player (or the search) points at.
/// Accepts the game folder itself, a version folder, or anything in between down to SavedVariables.
pub fn installs_at(picked: &Path) -> Vec<Install> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    // walking up: the player may have picked WTF, Account, an account or SavedVariables
    let mut up = Some(picked);
    for _ in 0..5 {
        match up {
            Some(p) if looks_like_flavour(p) && (flavour_name(p).starts_with('_') || is_forever(&flavour_name(p))) => {
                dirs.push(p.to_path_buf());
                break;
            }
            Some(p) => up = p.parent(),
            None => break,
        }
    }
    // walking down: the game folder holds one folder per game version
    if dirs.is_empty() {
        if let Ok(entries) = fs::read_dir(picked) {
            for e in entries.flatten() {
                let p = e.path();
                let name = flavour_name(&p);
                if is_dir(&p) && (name.starts_with('_') || is_forever(&name)) && looks_like_flavour(&p) {
                    dirs.push(p);
                }
            }
        }
    }
    let mut out: Vec<Install> = dirs
        .into_iter()
        .map(|d| Install {
            path: d.to_string_lossy().into_owned(),
            flavour: flavour_name(&d),
            files: saved_files(&d),
            addon_version: addon_version(&d),
        })
        .collect();
    // WoW Forever first, then whichever has the addon's file
    out.sort_by_key(|i| (!is_forever(&i.flavour), i.files.is_empty(), i.addon_version.is_none()));
    out
}

/// Places World of Warcraft is usually installed.
pub fn candidate_roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        use winreg::enums::*;
        use winreg::RegKey;
        for (hive, key) in [
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Blizzard Entertainment\World of Warcraft"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Blizzard Entertainment\World of Warcraft"),
            (HKEY_CURRENT_USER, r"SOFTWARE\Blizzard Entertainment\World of Warcraft"),
        ] {
            if let Ok(k) = RegKey::predef(hive).open_subkey(key) {
                if let Ok(path) = k.get_value::<String, _>("InstallPath") {
                    let p = PathBuf::from(path.trim_end_matches(['\\', '/']));
                    // the value points at a version folder such as ...\_retail_; the game folder is its parent
                    out.push(p.clone());
                    if let Some(parent) = p.parent() {
                        out.push(parent.to_path_buf());
                    }
                }
            }
        }
        for drive in b'C'..=b'Z' {
            let d = format!("{}:\\", drive as char);
            if !is_dir(Path::new(&d)) {
                continue;
            }
            for sub in [
                "World of Warcraft",
                "Program Files (x86)\\World of Warcraft",
                "Program Files\\World of Warcraft",
                "Games\\World of Warcraft",
                "Battle.net\\World of Warcraft",
                "Blizzard\\World of Warcraft",
            ] {
                out.push(PathBuf::from(format!("{d}{sub}")));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        out.push(PathBuf::from("/Applications/World of Warcraft"));
        if let Some(home) = std::env::var_os("HOME") {
            out.push(PathBuf::from(home).join("Applications").join("World of Warcraft"));
        }
    }
    out.retain(|p| is_dir(p));
    out.dedup();
    out
}

/// Every game version found on this computer, WoW Forever first.
pub fn detect() -> Vec<Install> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for root in candidate_roots() {
        for i in installs_at(&root) {
            if seen.insert(i.path.to_lowercase()) {
                out.push(i);
            }
        }
    }
    out.sort_by_key(|i| (!is_forever(&i.flavour), i.files.is_empty(), i.addon_version.is_none()));
    out
}

pub const MARKER_FILE: &str = "SyncApp.lua";
const MARKER_OFF: &str = "-- wowfah Sync (the optional Windows app) rewrites this file to tell the addon it is set up on this computer.\nWowfahSyncApp = nil\n";

fn marker_number(text: &str, key: &str) -> Option<u64> {
    let rest = text.split(key).nth(1)?;
    rest.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

fn marker_seen(text: &str) -> Option<u64> {
    marker_number(text, "seen =")
}

const PRICES_START: &str = "WowfahPrices =";

/// The part of the marker file that holds the price list, if any, so a refresh of the first line keeps it.
fn prices_block(text: &str) -> &str {
    text.find(PRICES_START).map_or("", |at| &text[at..])
}

fn marker_path(flavour_dir: &Path) -> PathBuf {
    flavour_dir.join("Interface").join("AddOns").join(ADDON_DIR).join(MARKER_FILE)
}

/// Tell the addon whether this app is linked, by rewriting the one small file the addon ships for that purpose.
/// The addon reads it when the game loads and only then offers its Save and sync button. The time in it is
/// refreshed once a day, so the addon stops trusting it a few weeks after the app is removed, and straight away
/// when the time of the last upload changes, so the addon can say what has not been uploaded yet. An addon too
/// old to have the file is left alone. Returns true if the file was rewritten.
pub fn mark_app(flavour_dir: &Path, version: &str, linked: bool, now: u64, uploaded: Option<u64>) -> bool {
    let path = marker_path(flavour_dir);
    let Ok(current) = fs::read_to_string(&path) else { return false };
    if !linked {
        return current.contains("seen =") && fs::write(&path, MARKER_OFF).is_ok();
    }
    let fresh = marker_seen(&current).is_some_and(|seen| now.saturating_sub(seen) < 86_400);
    if fresh && marker_number(&current, "uploaded =") == uploaded {
        return false;
    }
    let sent = uploaded.map_or(String::new(), |t| format!(", uploaded = {t}"));
    let text = format!(
        "-- Written by wowfah Sync so the addon knows the app is set up on this computer.\nWowfahSyncApp = {{ version = \"{version}\", seen = {now}{sent} }}\n{}",
        prices_block(&current)
    );
    fs::write(&path, text).is_ok()
}

/// Does the addon's file hold a price list? Installing or updating the addon puts the file back as shipped, without
/// one, so the app looks each time round and puts the list it holds back.
pub fn has_prices(flavour_dir: &Path) -> bool {
    fs::read_to_string(marker_path(flavour_dir)).map(|t| t.contains(PRICES_START)).unwrap_or(true)
}

/// Leave the addon the prices the website gave this account for its own auction house, for item tooltips. Written into the same marker file, after the app's own line. Nothing is written unless the app
/// has already marked the file as linked. Returns true if the file changed.
#[cfg(test)]
pub fn write_prices(flavour_dir: &Path, at: u64, house: &str, prices: &[(u32, Vec<u64>)], history: &[(u32, Vec<u64>)], names: &[(u32, String)]) -> bool {
    write_price_list(flavour_dir, at, house, prices, history, &[], names)
}

/// The same with guide prices: a rougher figure for items the list has no market price for (nothing listed now, or
/// random-stat gear), as [price, kind, days since it was listed]. Numbers only, three a row.
pub fn write_price_list(flavour_dir: &Path, at: u64, house: &str, prices: &[(u32, Vec<u64>)], history: &[(u32, Vec<u64>)],
                        guide: &[(u32, Vec<u64>)], names: &[(u32, String)]) -> bool {
    let path = marker_path(flavour_dir);
    let Ok(current) = fs::read_to_string(&path) else { return false };
    if marker_seen(&current).is_none() {
        return false;
    }
    let head = current.find(PRICES_START).map_or(current.as_str(), |i| &current[..i]).trim_end();
    let name: String = house.chars().filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-').take(60).collect();
    let mut list = String::new();
    // numbers only, so nothing the website sends can ever be more than a table of prices
    for (id, v) in prices.iter().filter(|(_, v)| v.first().is_some_and(|c| *c > 0)).take(15_000) {
        let nums: Vec<String> = v.iter().take(4).map(|n| n.to_string()).collect();
        list.push_str(&format!("[{id}]={{{}}},", nums.join(",")));
    }
    // the daily prices of the account's own items: a few hundred short rows at most, numbers only
    let mut lines = String::new();
    for (id, v) in history.iter().filter(|(_, v)| v.len() >= 2).take(400) {
        let nums: Vec<String> = v.iter().take(14).map(|n| n.to_string()).collect();
        lines.push_str(&format!("[{id}]={{{}}},", nums.join(",")));
    }
    let h = if lines.is_empty() { String::new() } else { format!(", h = {{{lines}}}") };
    let mut guides = String::new();
    for (id, v) in guide.iter().filter(|(_, v)| v.first().is_some_and(|c| *c > 0)).take(10_000) {
        let nums: Vec<String> = v.iter().take(3).map(|n| n.to_string()).collect();
        guides.push_str(&format!("[{id}]={{{}}},", nums.join(",")));
    }
    let g = if guides.is_empty() { String::new() } else { format!(", g = {{{guides}}}") };
    // item names, for the addon's search by name: letters, digits, spaces and plain punctuation, so a name can never
    // close its quotes or be anything but text
    let mut named = String::new();
    for (id, raw) in names.iter().take(15_000) {
        let clean = item_name(raw);
        if !clean.is_empty() {
            named.push_str(&format!("[{id}]=\"{clean}\","));
        }
    }
    let n = if named.is_empty() { String::new() } else { format!(", n = {{{named}}}") };
    let text = format!("{head}\n{PRICES_START} {{ at = {at}, house = \"{name}\", p = {{{list}}}{h}{g}{n} }}\n");
    text != current && fs::write(&path, text).is_ok()
}

/// An item's name as it may be written into the addon's file.
pub fn item_name(raw: &str) -> String {
    raw.chars().filter(|c| c.is_alphanumeric() || " '-:,.()!&".contains(*c)).take(80).collect::<String>().trim().to_string()
}

/// The kinds of file an addon is made of. Anything else in the download is left out, so the addon folder can only
/// ever receive addon files.
const ADDON_KINDS: [&str; 9] = ["lua", "toc", "xml", "txt", "md", "tga", "blp", "ttf", "ogg"];
const ADDON_MAX_FILES: usize = 400;
const ADDON_MAX_BYTES: u64 = 20_000_000;

fn addon_file(name: &str) -> bool {
    name == "LICENSE"
        || Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).is_some_and(|k| ADDON_KINDS.contains(&k.as_str()))
}

/// Put the addon into `Interface/AddOns` from the zip the website serves. Only files inside the zip's
/// `WowfahLedger` folder are written, never outside the addon's own folder, only addon file kinds, and no more
/// than an addon could reasonably hold however the zip was packed.
pub fn install_addon(flavour_dir: &Path, zip_bytes: &[u8]) -> Result<usize, String> {
    let target = flavour_dir.join("Interface").join("AddOns").join(ADDON_DIR);
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).map_err(|e| format!("The download was not a valid zip: {e}"))?;
    let mut written = 0;
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let Some(inner) = f.enclosed_name() else { continue };
        // keep what comes after the WowfahLedger folder, wherever that folder sits in the zip
        let parts: Vec<String> = inner.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let Some(at) = parts.iter().position(|p| p == ADDON_DIR) else { continue };
        let rest = &parts[at + 1..];
        if rest.is_empty() || rest.iter().any(|p| p == ".." || p.contains(':')) || !addon_file(&rest[rest.len() - 1]) {
            continue;
        }
        if written >= ADDON_MAX_FILES {
            return Err("The download holds more files than the addon should. Nothing more was written.".into());
        }
        let mut dest = target.clone();
        for p in rest {
            dest.push(p);
        }
        // never write through a link that something else put where an addon file belongs
        if fs::symlink_metadata(&dest).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Could not create the addon folder: {e}"))?;
        }
        let mut out = fs::File::create(&dest).map_err(|e| format!("Could not write {}: {e}", dest.display()))?;
        let room = ADDON_MAX_BYTES - total;
        total += std::io::copy(&mut std::io::Read::take(&mut f, room + 1), &mut out).map_err(|e| e.to_string())?;
        if total > ADDON_MAX_BYTES {
            return Err("The download is larger than the addon should be. Nothing more was written.".into());
        }
        written += 1;
    }
    if written == 0 {
        return Err("The download did not contain the addon.".into());
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wowfah-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn game(root: &Path) -> PathBuf {
        let forever = root.join("_forever_");
        let saved = forever.join("WTF").join("Account").join("12345#1").join("SavedVariables");
        fs::create_dir_all(&saved).unwrap();
        fs::write(saved.join(SAVED_FILE), "WowfahLedgerDB = {}\n").unwrap();
        fs::write(saved.join("WowfahLedger.lua.bak"), "old").unwrap();
        fs::create_dir_all(forever.join("WTF").join("Account").join("SavedVariables")).unwrap();
        let addon = forever.join("Interface").join("AddOns").join(ADDON_DIR);
        fs::create_dir_all(&addon).unwrap();
        fs::write(addon.join("WowfahLedger.toc"), "## Interface: 16001\n## Version: 0.4.0\n").unwrap();
        fs::create_dir_all(root.join("_retail_").join("WTF").join("Account")).unwrap();
        forever
    }

    #[test]
    fn marks_the_addon_only_when_it_ships_the_file() {
        let root = scratch("marker");
        let forever = game(&root);
        let file = forever.join("Interface").join("AddOns").join(ADDON_DIR).join(MARKER_FILE);
        assert!(!mark_app(&forever, "0.2.1", true, 1_000_000, None));    // an older addon: no file, nothing written
        assert!(!file.exists());
        fs::write(&file, MARKER_OFF).unwrap();
        assert!(!write_prices(&forever, 1_000_000, "EU Normal Alliance", &[(2589, vec![28, 25, 900])], &[], &[]));   // not linked yet: nothing written
        assert!(mark_app(&forever, "0.2.1", true, 1_000_000, None));
        assert_eq!(marker_seen(&fs::read_to_string(&file).unwrap()), Some(1_000_000));
        assert!(!mark_app(&forever, "0.2.1", true, 1_000_000 + 3600, None));   // fresh enough, left alone
        assert!(mark_app(&forever, "0.2.1", true, 1_000_000 + 3700, Some(1_003_650)));   // an upload happened: said at once
        assert_eq!(marker_number(&fs::read_to_string(&file).unwrap(), "uploaded ="), Some(1_003_650));
        assert!(!mark_app(&forever, "0.2.1", true, 1_000_000 + 3800, Some(1_003_650)));
        // the price list goes after the app's line and survives the daily refresh
        assert!(write_prices(&forever, 1_003_000, "EU \"Normal\" Alliance", &[(2589, vec![28, 25, 900]), (10620, vec![1374, 1300, 40]), (5, vec![0, 0, 0])], &[], &[]));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.ends_with("WowfahPrices = { at = 1003000, house = \"EU Normal Alliance\", p = {[2589]={28,25,900},[10620]={1374,1300,40},} }\n"));
        assert!(!write_prices(&forever, 1_003_000, "EU Normal Alliance", &[(2589, vec![28, 25, 900]), (10620, vec![1374, 1300, 40])], &[], &[]));   // unchanged
        assert!(mark_app(&forever, "0.2.1", true, 1_000_000 + 95_000, Some(1_003_650)));  // a day later, refreshed
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(marker_seen(&text), Some(1_095_000));
        assert!(text.contains("[10620]={1374,1300,40}"));
        assert_eq!(text.matches(PRICES_START).count(), 1);
        assert!(write_prices(&forever, 1_090_000, "EU Normal Alliance", &[(2589, vec![30, 29, 800])], &[], &[]));   // a new list replaces the old one
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("[2589]={30,29,800}") && !text.contains("[10620]") && text.matches(PRICES_START).count() == 1);
        assert!(!text.contains(" h = "));
        assert!(!text.contains(" n = "));
        assert!(has_prices(&forever));
        // the addon reinstalled: its file is back as shipped, and the app can tell the prices are gone
        let kept = fs::read_to_string(&file).unwrap();
        fs::write(&file, MARKER_OFF).unwrap();
        assert!(!has_prices(&forever));
        fs::write(&file, kept).unwrap();
        // names go in their own table, cleaned so that one can never be anything but a name
        assert!(write_prices(&forever, 1_091_000, "EU Normal Alliance", &[(2589, vec![30, 29, 800])], &[],
            &[(2589, "Linen Cloth".to_string()), (7, "Bad\" } os.exit() --".to_string()), (8, "Thieves' Tools".to_string()), (9, "\"\\".to_string())]));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(", n = {[2589]=\"Linen Cloth\",[7]=\"Bad  os.exit() --\",[8]=\"Thieves' Tools\",} }"));
        assert_eq!(text.matches('"').count() % 2, 0);
        // a week-ago price rides fourth, and the daily prices of the account's own items go in their own table:
        // fourteen days at most, and a single day is not a history
        let days: Vec<u64> = (1..=20).collect();
        assert!(write_prices(&forever, 1_091_000, "EU Normal Alliance", &[(2589, vec![30, 29, 800, 27, 99])], &[(2589, days), (4306, vec![7])], &[]));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("p = {[2589]={30,29,800,27},}, h = {[2589]={1,2,3,4,5,6,7,8,9,10,11,12,13,14},} }"));
        assert!(!text.contains("[4306]"));
        // guide prices go in a table of their own: three numbers a row, and a row with no price is left out
        assert!(write_price_list(&forever, 1_092_000, "EU Normal Alliance", &[(2589, vec![30, 29, 800])], &[],
            &[(15210, vec![42000, 1, 6, 99]), (15211, vec![0, 2, 0])], &[]));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("p = {[2589]={30,29,800},}, g = {[15210]={42000,1,6},} }"));
        assert!(!text.contains("[15211]"));
        assert!(mark_app(&forever, "0.2.1", false, 1_000_000 + 95_001, None)); // unlinked: put back as shipped, prices gone
        assert_eq!(fs::read_to_string(&file).unwrap(), MARKER_OFF);
        assert!(!mark_app(&forever, "0.2.1", false, 1_000_000 + 90_002, None));
    }

    #[test]
    fn finds_forever_first_from_the_game_folder() {
        let root = scratch("root");
        game(&root);
        let found = installs_at(&root);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].flavour, "_forever_");
        assert_eq!(found[0].files.len(), 1);
        assert_eq!(found[0].files[0].account, "12345#1");
        assert_eq!(found[0].addon_version.as_deref(), Some("0.4.0"));
        assert!(found[1].files.is_empty());
    }

    #[test]
    fn finds_it_from_any_folder_inside() {
        let root = scratch("inside");
        let forever = game(&root);
        for picked in [
            forever.clone(),
            forever.join("WTF"),
            forever.join("WTF").join("Account"),
            forever.join("WTF").join("Account").join("12345#1").join("SavedVariables"),
        ] {
            let found = installs_at(&picked);
            assert_eq!(found.len(), 1, "picked {}", picked.display());
            assert_eq!(found[0].files.len(), 1);
        }
    }

    #[test]
    fn nothing_in_an_unrelated_folder() {
        let root = scratch("empty");
        fs::create_dir_all(root.join("Documents")).unwrap();
        assert!(installs_at(&root).is_empty());
    }

    #[test]
    fn installs_only_the_addon_folder_from_the_zip() {
        let root = scratch("zip");
        let forever = root.join("_forever_");
        fs::create_dir_all(forever.join("Interface").join("AddOns")).unwrap();
        let mut buf = Vec::new();
        {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("wowfah-ledger/READ ME.txt", opts).unwrap();
            z.write_all(b"hello").unwrap();
            z.start_file("wowfah-ledger/WowfahLedger/WowfahLedger.toc", opts).unwrap();
            z.write_all(b"## Version: 9.9.9\n").unwrap();
            z.start_file("wowfah-ledger/WowfahLedger/Core.lua", opts).unwrap();
            z.write_all(b"-- core").unwrap();
            z.start_file("wowfah-ledger/WowfahLedger/helper.exe", opts).unwrap();     // not an addon file: left out
            z.write_all(b"MZ").unwrap();
            z.start_file("wowfah-ledger/WowfahLedger/run.bat", opts).unwrap();
            z.write_all(b"echo").unwrap();
            z.finish().unwrap();
        }
        assert_eq!(install_addon(&forever, &buf).unwrap(), 2);
        assert_eq!(addon_version(&forever).as_deref(), Some("9.9.9"));
        assert!(!forever.join("Interface").join("AddOns").join("READ ME.txt").exists());
        let addon = forever.join("Interface").join("AddOns").join(ADDON_DIR);
        assert!(addon.join("Core.lua").exists() && !addon.join("helper.exe").exists() && !addon.join("run.bat").exists());
        assert!(addon_file("LICENSE") && addon_file("Icon.TGA") && !addon_file("x.lua.exe") && !addon_file("noext"));
        assert!(install_addon(&forever, b"not a zip").is_err());
    }
}
