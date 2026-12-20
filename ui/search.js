// The search box. Results as you type come from the price list the app already holds for your own auction house;
// nothing is asked of the website until you choose. Enter on a result opens that item's page, Enter on plain text
// opens the site's own search with it.
(function () {
  "use strict";
  var tauri = window.__TAURI__;
  if (!tauri) return;
  var invoke = tauri.core.invoke, q = document.getElementById("q"), list = document.getElementById("found"), tip = document.getElementById("tip");
  var found = [], picked = -1, asked = 0;

  function coins(copper) {
    var c = Math.round(copper || 0), g = Math.floor(c / 10000), s = Math.floor(c % 10000 / 100), k = c % 100, out = document.createElement("span");
    out.className = "coins";
    function part(n, cls, letter) { var b = document.createElement("b"); b.className = cls; b.textContent = n + letter; out.appendChild(b); }
    if (g) part(g.toLocaleString("en-GB"), "g", "g");
    if (s || g) part(s, "s", "s");
    if (!g || g < 10) part(k, "c", "c");
    return out;
  }
  function week(e) {
    var t = document.createElement("span");
    if (!e.week) { t.className = "wk flat"; t.textContent = "new this week"; return t; }
    var p = Math.round((e.market / e.week - 1) * 100);
    t.className = "wk " + (p > 0 ? "up" : p < 0 ? "down" : "flat");
    t.textContent = p === 0 ? "level this week" : (p > 0 ? "up " : "down ") + Math.abs(p) + "% this week";
    return t;
  }
  function paint() {
    list.textContent = "";
    found.forEach(function (e, i) {
      var li = document.createElement("li"), name = document.createElement("span"), side = document.createElement("span"), low = document.createElement("small");
      li.setAttribute("role", "option"); li.id = "f" + i; li.setAttribute("aria-selected", i === picked ? "true" : "false");
      name.className = "name"; name.textContent = e.name;
      low.appendChild(document.createTextNode(e.sold.toLocaleString("en-GB") + " sold a day, lowest "));
      low.appendChild(coins(e.low || e.market)); low.appendChild(document.createTextNode(", ")); low.appendChild(week(e));
      name.appendChild(low);
      side.className = "price"; side.appendChild(coins(e.market));
      li.appendChild(name); li.appendChild(side);
      li.addEventListener("mousedown", function (ev) { ev.preventDefault(); open(i); });
      li.addEventListener("mousemove", function () { if (picked !== i) { picked = i; mark(); } });
      list.appendChild(li);
    });
    q.setAttribute("aria-expanded", found.length ? "true" : "false");
    tip.hidden = found.length > 0;
    mark();
  }
  function mark() {
    Array.prototype.forEach.call(list.children, function (li, i) { li.setAttribute("aria-selected", i === picked ? "true" : "false"); });
    if (picked >= 0) q.setAttribute("aria-activedescendant", "f" + picked); else q.removeAttribute("aria-activedescendant");
  }
  function clear() { q.value = ""; found = []; picked = -1; paint(); invoke("suggest", { text: "" }); }
  function open(i) { var e = found[i]; if (!e) return; clear(); invoke("open_item", { id: e.id }); }
  function ask() {
    var mine = ++asked;
    invoke("suggest", { text: q.value }).then(function (rows) {
      if (mine !== asked) return;              // an answer to older text
      found = rows || []; picked = found.length ? 0 : -1; paint();
    }).catch(function () {});
  }
  q.addEventListener("input", ask);
  document.getElementById("form").addEventListener("submit", function (e) {
    e.preventDefault();
    if (picked >= 0 && found[picked]) { open(picked); return; }
    var text = q.value;
    clear();
    if (text.trim()) invoke("search_site", { text: text }); else invoke("hide_search");
  });
  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape") { clear(); invoke("hide_search"); }
    else if (e.key === "ArrowDown" && found.length) { e.preventDefault(); picked = (picked + 1) % found.length; mark(); }
    else if (e.key === "ArrowUp" && found.length) { e.preventDefault(); picked = (picked - 1 + found.length) % found.length; mark(); }
    else if (e.key === "Tab" && found.length) { e.preventDefault(); picked = -1; mark(); }       // Tab lets Enter search the site for the text as typed
  });
  tauri.event.listen("search-shown", function () { clear(); q.focus(); });
  window.addEventListener("focus", function () { q.focus(); });
})();
