// The app's window. All the work happens in the app; this only shows its state and passes on button presses.
(function () {
  var tauri = window.__TAURI__, invoke = tauri.core.invoke;
  var $ = function (id) { return document.getElementById(id); };
  var latest = null, told = {};

  function ago(seconds) {
    var d = Math.max(0, Math.floor(Date.now() / 1000) - seconds);
    if (d < 90) return "just now";
    if (d < 5400) return Math.round(d / 60) + " minutes ago";
    if (d < 129600) return Math.round(d / 3600) + " hours ago";
    return Math.round(d / 86400) + " days ago";
  }
  function until(seconds) {
    var d = seconds - Math.floor(Date.now() / 1000);
    if (d < 45) return "in under a minute";
    return "in about " + Math.round(d / 60) + (Math.round(d / 60) === 1 ? " minute" : " minutes");
  }
  function older(a, b) {     // is version a older than version b
    var x = String(a).split(".").map(Number), y = String(b).split(".").map(Number);
    for (var i = 0; i < 3; i++) { if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) < (y[i] || 0); }
    return false;
  }

  function show(s) {
    $("version").textContent = "Version " + s.version;
    var err = $("error"); err.hidden = !s.error; err.textContent = s.error || "";

    // 1. the game
    var haveFolder = !!s.folder, haveFile = s.files.length > 0;
    $("step-game").className = "step " + (haveFolder && s.addon_version ? "done" : "todo") + (told["step-game"] ? " told" : "");
    $("game-path").textContent = haveFolder ? s.folder : "World of Warcraft: Forever was not found";
    var note = "";
    if (!haveFolder) note = "Choose your World of Warcraft folder. In the Battle.net app: the cog next to Play, then Show in Explorer.";
    else if (!s.addon_version) note = "The wowfah Ledger addon is not installed in this game yet.";
    else if (latest && older(s.addon_version, latest)) note = "Addon version " + s.addon_version + " is installed. Version " + latest + " is available.";
    else if (!haveFile) note = "Addon version " + s.addon_version + " is installed. Play, collect some auction mail, then log out or type /reload.";
    else note = "Addon version " + s.addon_version + " installed. Saved file last written " + ago(s.files[0].modified) + ".";
    $("game-note").textContent = note;
    var addon = $("addon");
    addon.hidden = !haveFolder || (!!s.addon_version && !(latest && older(s.addon_version, latest)));
    addon.textContent = s.addon_version ? "Update the addon" : "Install the addon";

    // 2. the account
    $("step-link").className = "step " + (s.linked ? "done" : "todo") + (told["step-link"] ? " told" : "");
    $("link-state").textContent = s.linked ? "Linked to " + (s.account_name || "your account") : s.linking ? "Waiting for you in the browser" : "Not linked";
    $("link-note").textContent = s.linked ? "This computer is called " + s.device + " on your account page. It can upload your addon file and nothing else."
      : s.link_code ? "Type this code at wowfah.com/link. The page has opened in your browser."
      : s.linking ? "Sign in with Discord on the page that opened, then press Link this computer."
      : "Opens wowfah.com in your browser. Sign in with Discord there and press Link this computer.";
    var code = $("link-code"); code.hidden = !s.link_code; code.textContent = s.link_code || "";
    $("link").hidden = s.linked || s.linking; $("link-with-code").hidden = s.linked || s.linking;
    $("cancel").hidden = !s.linking; $("unlink").hidden = !s.linked;

    // 3. uploading
    var ready = s.linked && haveFolder;
    $("step-sync").className = "step " + (ready ? "done" : "") + (told["step-sync"] ? " told" : "");
    $("sync").disabled = !ready;
    $("sync-state").textContent = !ready ? "Waiting for steps 1 and 2"
      : s.last_sync ? (s.last_message || "Uploaded.") + " Last upload " + ago(s.last_sync) + "."
      : (s.last_message || "Ready. Your first upload happens after you next log out of the game.");
    if (ready && s.schedule === "manual") $("sync-state").textContent += " Automatic sending is off.";
    else if (ready && s.next_check) $("sync-state").textContent += " Next check " + until(s.next_check) + ".";
    $("autostart").checked = s.autostart; $("schedule").value = s.schedule;
    $("hotkey").checked = s.hotkey;
    if (!capturing) $("keys").textContent = pretty(s.hotkey_keys);
    $("keys").disabled = !s.hotkey;
    $("hotkey-label").textContent = s.hotkey_taken ? "Search box (those keys are taken):" : "Search box on";

    // the price list held for the addon's tooltips and the search box
    var p = $("prices"), text = $("prices-text");
    p.className = "prices" + (s.prices_note ? " none" : "");
    if (s.prices_note) text.textContent = s.prices_note;
    else if (s.prices_items) {
      text.textContent = "";
      var n = document.createElement("b"); n.textContent = s.prices_items.toLocaleString("en-GB") + " prices";
      text.appendChild(n);
      text.appendChild(document.createTextNode((s.prices_house ? " for " + s.prices_house : "") + (s.prices_at ? ", as of " + ago(s.prices_at) : "")
        + ". They show on item tooltips after /reload" + (s.prices_named ? ", and the search box finds " + s.prices_named.toLocaleString("en-GB") + " items by name." : ".")));
    } else text.textContent = s.linked ? "Prices for the addon and the search box arrive within a minute of linking." : "Prices for the addon and the search box arrive once this computer is linked.";
  }

  // the ? on a step shows or hides its explanation
  Array.prototype.forEach.call(document.querySelectorAll(".why"), function (b) {
    b.addEventListener("click", function () { told[b.dataset.why] = !told[b.dataset.why]; refresh(); });
  });

  // ---- the key combination for the search box: click the button, then press the keys ----
  var capturing = false, mac = /Mac/.test(navigator.platform);
  function pretty(keys) {
    return String(keys || "").split("+").map(function (k) {
      if (k === "Control") return "Ctrl";
      if (k === "Alt") return mac ? "Option" : "Alt";
      if (k === "Super") return mac ? "Cmd" : "Win";
      return k.replace(/^Key|^Digit/, "");
    }).join("+");
  }
  function note(text) { $("foot-note").textContent = text || "Closing this window keeps it running in the tray."; }
  function stopCapture() { capturing = false; $("keys").classList.remove("on"); refresh(); }
  $("keys").addEventListener("click", function () {
    if (capturing) { note(""); stopCapture(); return; }
    capturing = true; this.classList.add("on"); this.textContent = "Press the keys";
    note("Hold at least two of Ctrl, Alt and Shift and press a letter, number or function key. Esc cancels.");
  });
  document.addEventListener("keydown", function (e) {
    if (!capturing) return;
    e.preventDefault();
    if (e.key === "Escape") { note(""); stopCapture(); return; }
    if (["Control", "Alt", "Shift", "Meta"].indexOf(e.key) >= 0) return;       // still holding modifiers
    var parts = [];
    if (e.ctrlKey) parts.push("Control");
    if (e.altKey) parts.push("Alt");
    if (e.shiftKey) parts.push("Shift");
    if (e.metaKey) parts.push("Super");
    parts.push(e.code);
    invoke("set_search_keys", { keys: parts.join("+") })
      .then(function (s) { capturing = false; $("keys").classList.remove("on"); note("Search box keys changed to " + pretty(s.hotkey_keys) + "."); show(s); })
      .catch(function (err) { note(String(err)); $("keys").textContent = "Press the keys"; });
  }, true);

  function run(command, args) {
    return invoke(command, args || {}).then(function (s) { if (s && s.version) show(s); return s; })
      .catch(function (e) { var err = $("error"); err.hidden = false; err.textContent = String(e); });
  }

  $("choose").addEventListener("click", function () { run("choose_folder"); });
  $("find").addEventListener("click", function () { $("game-path").textContent = "Searching"; run("find_game"); });
  $("addon").addEventListener("click", function () { $("addon").disabled = true; run("install_addon").then(function () { $("addon").disabled = false; }); });
  $("link").addEventListener("click", function () { run("start_link", { withCode: false }).then(refresh); });
  $("link-with-code").addEventListener("click", function () { run("start_link", { withCode: true }).then(refresh); });
  $("cancel").addEventListener("click", function () { invoke("cancel_link"); });
  $("unlink").addEventListener("click", function () { run("unlink"); });
  $("sync").addEventListener("click", function () { $("sync-state").textContent = "Uploading"; run("sync_now"); });
  $("ledger").addEventListener("click", function () { invoke("open_site", { page: "/ledger" }); });
  $("autostart").addEventListener("change", function () { run("set_autostart", { on: this.checked }); });
  $("hotkey").addEventListener("change", function () { run("set_hotkey", { on: this.checked }); });
  $("schedule").addEventListener("change", function () { run("set_schedule", { schedule: this.value }); });

  function refresh() { return run("get_status"); }
  tauri.event.listen("status", function (e) { show(e.payload); });
  invoke("latest_addon").then(function (v) { latest = v; refresh(); }).catch(function () {});
  // a newer version of this app on the website: say so, and open its page on a click
  function checkApp() {
    invoke("newer_app").then(function (v) {
      if (!v) return;
      var t = $("tagline");
      t.textContent = "Version " + v + " of wowfah Sync is available. Click here to get it.";
      t.className = "newer";
      t.onclick = function () { invoke("open_site", { page: "/sync" }); };
    }).catch(function () {});
  }
  checkApp();
  setInterval(checkApp, 6 * 3600 * 1000);
  refresh();
  setInterval(refresh, 30000);      // keeps "5 minutes ago" honest
})();
