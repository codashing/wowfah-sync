//! Talking to wowfah.com: linking this computer to an account, and uploading the saved file.
use base64::Engine;
use rand::Rng;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const LINK_MINUTES: u64 = 10;
pub const MAX_FILE: u64 = 6_000_000;

pub fn site() -> String {
    // A different address can be set for testing. In the app people install it can only be this computer itself,
    // so nothing set in the environment can send the upload key to another site.
    match std::env::var("WOWFAH_SITE") {
        Ok(s) if is_this_computer(&s) || (cfg!(debug_assertions) && s.starts_with("https://")) => {
            s.trim_end_matches('/').to_string()
        }
        _ => "https://wowfah.com".to_string(),
    }
}

/// Plain http is only accepted for this computer itself, with or without a port: not for a name that merely starts the same way.
fn is_this_computer(address: &str) -> bool {
    ["http://127.0.0.1", "http://localhost"].iter().any(|base| {
        address.strip_prefix(base).is_some_and(|rest| {
            rest.is_empty() || rest == "/" || (rest.starts_with(':') && rest[1..].trim_end_matches('/').chars().all(|c| c.is_ascii_digit()))
        })
    })
}

/// An answer from the site as JSON, read up to a limit so no answer can fill this computer's memory.
trait Capped {
    fn json_up_to<T: serde::de::DeserializeOwned>(self, most: u64) -> Result<T, ()>;
}
impl Capped for ureq::Response {
    fn json_up_to<T: serde::de::DeserializeOwned>(self, most: u64) -> Result<T, ()> {
        serde_json::from_reader(self.into_reader().take(most)).map_err(|_| ())
    }
}
const SMALL_ANSWER: u64 = 100_000;
const PRICE_ANSWER: u64 = 20_000_000;

fn agent() -> ureq::Agent {
    // No redirects are followed: every address this app asks for answers directly, so the upload key and the addon
    // download can never be sent on to another address. Plain http is refused unless the site is this computer.
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .redirects(0)
        .https_only(site().starts_with("https://"))
        .user_agent(concat!("wowfah-uploader/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn random(n: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut rng = rand::thread_rng();
    (0..n).map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char).collect()
}

/// A PKCE pair: the secret this app keeps, and the hash of it that the website is shown.
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

pub fn pkce() -> Pkce {
    let verifier = random(64);
    let challenge = challenge_for(&verifier);
    Pkce { verifier, challenge }
}

pub fn challenge_for(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && s.is_char_boundary(i + 1) && s.is_char_boundary(i + 3) {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `code` and `state` from the first line of the browser's request: `GET /done?code=..&state=.. HTTP/1.1`.
pub fn parse_callback(request: &str) -> Option<(String, String)> {
    let line = request.lines().next()?;
    let path = line.split_whitespace().nth(1)?;
    let query = path.strip_prefix("/done?")?;
    let (mut code, mut state) = (None, None);
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=')?;
        match k {
            "code" => code = Some(decode(v)),
            "state" => state = Some(decode(v)),
            _ => {}
        }
    }
    Some((code?, state?))
}

#[derive(Debug, Deserialize)]
pub struct Linked {
    pub token: String,
    pub user: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: String,
}

fn message(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let text = resp.into_string().unwrap_or_default();
            serde_json::from_str::<ErrorBody>(&text)
                .ok()
                .map(|b| b.error)
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| format!("wowfah.com answered with error {code}."))
        }
        ureq::Error::Transport(_) => "Could not reach wowfah.com. Check your internet connection.".to_string(),
    }
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>wowfah Sync</title>\
<body style=\"font:16px system-ui;background:#0f1512;color:#e9e6d8;display:grid;place-items:center;height:100vh;margin:0\">\
<div style=\"text-align:center\"><h1 style=\"color:#d4a44c;font-size:22px\">This computer is linked</h1>\
<p>You can close this tab and go back to wowfah Sync.</p></div>";

/// One-click linking. Opens wowfah.com in the browser, waits for it to call back on this computer, and swaps
/// the one-time code for an upload token. Returns the token and the account's name.
pub fn link_with_browser(device: &str, cancel: &AtomicBool) -> Result<Linked, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "Could not open a local port for linking. Use Link with a code instead.".to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let secret = pkce();
    let state = random(24);
    let url = format!(
        "{}/link?challenge={}&port={}&state={}&name={}",
        site(), secret.challenge, port, state, encode(device)
    );
    open::that(&url).map_err(|_| "Could not open your browser. Use Link with a code instead.".to_string())?;
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Linking was cancelled.".into());
        }
        if started.elapsed() > Duration::from_secs(LINK_MINUTES * 60) {
            return Err("Linking ran out of time. Try again.".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let parsed = parse_callback(&request);
                let ok = matches!(&parsed, Some((_, s)) if *s == state);
                let body = if ok { DONE_PAGE } else { "Not found" };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
                    if ok { "200 OK" } else { "404 Not Found" }, body.len(), body
                );
                let _ = stream.flush();
                if let (true, Some((code, _))) = (ok, parsed) {
                    return agent()
                        .post(&format!("{}/api/v1/link/token", site()))
                        .send_json(serde_json::json!({ "code": code, "verifier": secret.verifier }))
                        .map_err(message)?
                        .json_up_to::<Linked>(SMALL_ANSWER)
                        .map_err(|_| "wowfah.com sent an answer this app did not understand.".to_string());
                }
                // anything else (a favicon request, a stray connection) is ignored and we keep waiting
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(150)),
            Err(e) => return Err(format!("Linking failed: {e}")),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CodeStart {
    pub user_code: String,
}

/// Linking with a typed code, for when the browser cannot call back to this computer.
pub fn link_code_start(device: &str) -> Result<(CodeStart, String), String> {
    let secret = pkce();
    let start = agent()
        .post(&format!("{}/api/v1/link/start", site()))
        .send_json(serde_json::json!({ "challenge": secret.challenge, "name": device }))
        .map_err(message)?
        .json_up_to::<CodeStart>(SMALL_ANSWER)
        .map_err(|_| "wowfah.com sent an answer this app did not understand.".to_string())?;
    Ok((start, secret.verifier))
}

pub fn link_code_wait(user_code: &str, verifier: &str, cancel: &AtomicBool) -> Result<Linked, String> {
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Linking was cancelled.".into());
        }
        if started.elapsed() > Duration::from_secs(LINK_MINUTES * 60) {
            return Err("The code ran out of time. Try again.".into());
        }
        std::thread::sleep(Duration::from_secs(3));
        let resp = agent()
            .post(&format!("{}/api/v1/link/token", site()))
            .send_json(serde_json::json!({ "user_code": user_code, "verifier": verifier }));
        match resp {
            Ok(r) if r.status() == 202 => continue,
            Ok(r) => {
                return r.json_up_to::<Linked>(SMALL_ANSWER).map_err(|_| "wowfah.com sent an answer this app did not understand.".to_string());
            }
            Err(e) => return Err(message(e)),
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize, Default)]
pub struct LootSummary {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub sources: u64,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize, Default)]
pub struct UploadResult {
    #[serde(rename = "new", default)]
    pub new_records: u64,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub addon_version: String,
    #[serde(default)]
    pub loot: LootSummary,
}

pub enum UploadError {
    /// The token no longer works: the computer was removed on the account page.
    Unlinked,
    Other(String),
}

pub fn upload(token: &str, body: &[u8]) -> Result<UploadResult, UploadError> {
    if body.len() as u64 > MAX_FILE {
        return Err(UploadError::Other("The saved file is too large to upload.".into()));
    }
    let resp = agent()
        .post(&format!("{}/api/v1/ledger/upload", site()))
        .set("Authorization", &format!("Bearer {token}"))
        .set("Content-Type", "text/plain")
        .send_bytes(body);
    match resp {
        Ok(r) => r.json_up_to::<UploadResult>(SMALL_ANSWER).map_err(|_| UploadError::Other("wowfah.com sent an answer this app did not understand.".into())),
        Err(ureq::Error::Status(401, _)) => Err(UploadError::Unlinked),
        Err(e) => Err(UploadError::Other(message(e))),
    }
}

/// Prices on the account's own auction house for the addon's tooltips: each item is [market, lowest, sold a day, market a week ago].
#[derive(Debug, Clone, Deserialize, Default)]
pub struct Prices {
    #[serde(default)]
    pub house: Option<String>,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub prices: std::collections::BTreeMap<String, Vec<u64>>,
    /// Daily market prices, oldest first, for the account's own items only (its watchlist and what it has traded).
    #[serde(default)]
    pub history: std::collections::BTreeMap<String, Vec<u64>>,
    /// A rougher figure for items with no market price in the list: [price, kind, days since it was listed].
    #[serde(default)]
    pub guide: std::collections::BTreeMap<String, Vec<u64>>,
    /// The names of the items in the list. Sent only when they differ from the copy this app says it holds.
    #[serde(default)]
    pub names: std::collections::BTreeMap<String, String>,
    /// A short fingerprint of the names, sent back with the next request so they are not sent twice.
    #[serde(default)]
    pub names_v: Option<String>,
}

/// The fingerprint as it may be put in an address: the site sends sixteen hex digits, and nothing else is passed on.
fn fingerprint(v: &str) -> Option<&str> {
    (!v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_hexdigit())).then_some(v)
}

/// The price list, or why there is none, in words fit to show.
pub fn prices(token: &str, names_v: Option<&str>) -> Result<Prices, String> {
    let held = names_v.and_then(fingerprint).map(|v| format!("?nv={v}")).unwrap_or_default();
    agent()
        .get(&format!("{}/api/v1/sync/prices{held}", site()))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(message)?
        .json_up_to::<Prices>(PRICE_ANSWER)
        .map_err(|_| "wowfah.com sent a price list this app did not understand.".to_string())
}

/// The public half of the key the addon download is signed with. The private half is kept off the website's
/// server, so a download the server hands out is only installed if it is the one that was published.
const ADDON_KEY: [u8; 32] = [0x58, 0xa6, 0x77, 0x26, 0xbe, 0xc1, 0x3b, 0xcf, 0x80, 0x68, 0x2f, 0x64, 0x30, 0x2e, 0xdd, 0xb9, 0x8b, 0xdc, 0x20, 0x6e, 0x02, 0x67, 0xdc, 0x3e, 0x0a, 0xf7, 0x3d, 0xe7, 0xe4, 0x5b, 0x87, 0x19];

/// Is this the signature (base64, Ed25519) of these bytes under the addon key?
pub fn signed(bytes: &[u8], signature: &str) -> bool {
    let Ok(sig) = base64::engine::general_purpose::STANDARD.decode(signature.trim()) else { return false };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, ADDON_KEY).verify(bytes, &sig).is_ok()
}

/// The addon as the website serves it, handed on only when its signature checks out.
pub fn download_addon() -> Result<Vec<u8>, String> {
    let address = format!("{}/static/downloads/WowfahLedger.zip", site());
    let resp = agent().get(&address).call().map_err(message)?;
    let mut bytes = Vec::new();
    resp.into_reader().take(5_000_000).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let mut signature = String::new();
    agent()
        .get(&format!("{address}.sig"))
        .call()
        .map_err(|_| "The addon download could not be checked just now, so it was not installed. Try again in a few minutes.".to_string())?
        .into_reader()
        .take(400)
        .read_to_string(&mut signature)
        .map_err(|e| e.to_string())?;
    if !signed(&bytes, &signature) {
        return Err("The addon download did not pass its signature check, so it was not installed. Try again in a few minutes, or get the addon from wowfah.com/addon.".into());
    }
    Ok(bytes)
}

/// The version of this app the website offers, to tell the player when theirs is older.
pub fn latest_sync_version() -> Option<String> {
    let text = agent().get(&format!("{}/static/downloads/sync-version.txt", site())).call().ok()?.into_string().ok()?;
    let v = text.split_whitespace().next()?;
    (v.len() < 12 && v.split('.').count() <= 3 && v.split('.').all(|n| !n.is_empty() && n.len() <= 3 && n.chars().all(|c| c.is_ascii_digit())))
        .then(|| v.to_string())
}

pub fn latest_addon_version() -> Option<String> {
    let text = agent().get(&format!("{}/static/downloads/version.txt", site())).call().ok()?.into_string().ok()?;
    let v = text.trim();
    (!v.is_empty() && v.len() < 20).then(|| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_fingerprint_goes_in_the_address() {
        assert_eq!(fingerprint("0a1b2c3d4e5f6071"), Some("0a1b2c3d4e5f6071"));
        assert_eq!(fingerprint("abc&x=1"), None);
        assert_eq!(fingerprint(""), None);
        assert_eq!(fingerprint(&"a".repeat(40)), None);
    }

    #[test]
    fn a_price_list_without_names_still_reads() {
        let old: Prices = serde_json::from_str(r#"{"house":"EU Normal Alliance","at":5,"prices":{"2589":[28,25,900]}}"#).unwrap();
        assert!(old.names.is_empty() && old.names_v.is_none());
        let new: Prices = serde_json::from_str(r#"{"house":null,"at":0,"prices":{},"history":{},"names_v":"ab12","names":{"2589":"Linen Cloth"}}"#).unwrap();
        assert_eq!((new.names.get("2589").map(String::as_str), new.names_v.as_deref()), (Some("Linen Cloth"), Some("ab12")));
    }


    #[test]
    fn challenge_matches_the_published_example() {
        // RFC 7636 appendix B
        assert_eq!(challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let p = pkce();
        assert_eq!(p.verifier.len(), 64);
        assert_eq!(p.challenge.len(), 43);
    }

    #[test]
    fn the_addon_signature_is_checked() {
        let sig = "GhMa6oRLtZwjZzGssn2Xoo04hfktkdyGy1DP/fucKgxVEtdGgZrgENmm+YcHTS124xIJCui+SjmLildMlHnKBQ==";
        assert!(signed(b"wowfah addon signing test", sig));
        assert!(signed(b"wowfah addon signing test", &format!("{sig}\n")));
        assert!(!signed(b"wowfah addon signing test.", sig));
        assert!(!signed(b"", sig));
        assert!(!signed(b"wowfah addon signing test", ""));
        assert!(!signed(b"wowfah addon signing test", "not base64 at all"));
        assert!(!signed(b"wowfah addon signing test", &sig.replace("GhMa", "GhMb")));
    }

    #[test]
    fn plain_http_is_for_this_computer_only() {
        assert!(is_this_computer("http://127.0.0.1:8766"));
        assert!(is_this_computer("http://localhost:8000/"));
        assert!(is_this_computer("http://localhost"));
        assert!(!is_this_computer("http://localhost.example.com"));
        assert!(!is_this_computer("http://127.0.0.1.example.com:80"));
        assert!(!is_this_computer("http://127.0.0.1:80@example.com"));
    }

    #[test]
    fn reads_the_callback_line() {
        let got = parse_callback("GET /done?code=abc-DEF_1&state=xyz%2D1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(got, Some(("abc-DEF_1".to_string(), "xyz-1".to_string())));
        assert_eq!(parse_callback("GET /favicon.ico HTTP/1.1\r\n\r\n"), None);
        assert_eq!(parse_callback("GET /done?code=only HTTP/1.1\r\n\r\n"), None);
    }

    #[test]
    fn encodes_a_computer_name_for_a_link() {
        assert_eq!(encode("Sam's PC"), "Sam%27s%20PC");
    }
}
