# wowfah Sync

**View only. Not open source.** This code is published so you can read exactly what the app does on your computer.
You may not copy, change, build on or reuse it. See [LICENSE](LICENSE). Get the app only from
[wowfah.com/sync](https://wowfah.com/sync).

wowfah Sync is a small, optional tray app for Windows and Mac that keeps your [wowfah.com](https://wowfah.com)
ledger up to date. It watches the wowfah Ledger addon's saved file and sends it to the site after the game writes it,
so you never upload by hand.

## What it reads

- One file per game account: `WTF/Account/<account>/SavedVariables/WowfahLedger.lua`. It reads it as text and never
  runs it.
- The addon's version file, `Interface/AddOns/WowfahLedger/WowfahLedger.toc`, to know whether the addon is up to date.

Nothing else in the game folder is opened.

## What it writes

Only inside the addon's own folder, `Interface/AddOns/WowfahLedger/`:

- `SyncApp.lua`, a small file that tells the addon the app is set up, so the addon can offer its Save and sync button.
- The price list for your home auction house, so the addon can show prices in item tooltips.
- The addon itself, when you press Install or Update in the app.

Its own settings and a copy of the price list are kept in the app's settings folder.

## What it sends and receives

It talks to wowfah.com and nowhere else.

- **Sends:** your ledger file, after the game has written it.
- **Receives:** the price list for your own home auction house, about every 30 minutes; the addon download, which is
  installed only if it carries the right signature (the public half of the signing key is in `src-tauri/src/site.rs`);
  and whether a newer version of the app is out.

## Your key

The app holds no Discord, Google or wowfah password. You link it once on wowfah.com, and the site gives it a key that
works only for uploading your ledger and fetching your price list. The key is kept in Windows Credential Manager or
the Mac keychain. To cut a computer off, remove it under Linked computers on your account page.

## When it sends

You choose in the window: as soon as the game saves (the default), every 1, 5 or 10 minutes, or only when you press
Sync now. The game writes the saved file when you log out or type `/reload`, so that is when there is something new
to send.

## The search box

A key combination (Control, Alt, Shift and F unless you change it) opens a small search box. It suggests items from
the price list the app already holds and opens the item's page on wowfah.com. What you type is not sent anywhere until
you press Enter.

## Which version this is

This is the code of wowfah Sync 0.3.5, the version offered on wowfah.com. Each new version is published here when it
is released. The installers are built by GitHub Actions with the workflow in `.github/workflows/build.yml`.
`package-lock.json` and `src-tauri/Cargo.lock` are committed, so every build uses the exact dependency versions that
were tested. Building it yourself is allowed only to check that it matches the installer on wowfah.com.

## Licence

Copyright (c) 2026 wowfah.com. All rights reserved. View only, under the terms in [LICENSE](LICENSE). Questions:
[wowfah.com/contact](https://wowfah.com/contact).
