<p align="center">
  <a href="README.md">🇰🇷 한국어</a> ·
  <strong>🇺🇸 English</strong> ·
  <a href="README.ja.md">🇯🇵 日本語</a> ·
  <a href="README.zh.md">🇨🇳 简体中文</a>
</p>

# ordr_helper_mac — ORDR Mix Helper for Mac

An ultra-lightweight, Mac-native **One Piece Random Defense (ORDR)** mix helper for Warcraft III.  
No website or account login needed — it automatically reads your local `ORDR` map and tracks **what you can craft right now and what materials are missing** in real time.

> ⬇️ **[Download ordr_helper_mac v0.5.2 for Mac (.zip)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.5.2/ordr_helper_mac.zip)** · [View Release Notes (v0.5.2)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/tag/v0.5.2)  
> macOS 14+ · Apple Silicon (all M-series) & Intel · Auto-switches Korean / English / Japanese / Chinese

![Live Mix Helper Main View](docs/screenshots/helper-main.png)

---

## ⚡ 1-Minute Setup & How to Use

### 1. Install
1. Click **[Download ordr_helper_mac.zip (v0.5.2)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.5.2/ordr_helper_mac.zip)** and unzip the file.
2. Move **`ordr_helper_mac.app`** into your **Applications** folder and open it.

> [!TIP]
> ### ⚠️ If macOS Shows a Security Warning on First Launch
> Because this is a free indie app without a paid Apple Developer signature, macOS may show **"Unidentified developer"**, **"Apple cannot check it for malicious software"**, or **"is damaged and can't be opened"** on first launch. *(The file is not actually damaged!)* Allow it **just once** using either method below:
>
> - **Option 1 (System Settings):** Close the popup, open **`System Settings` → `Privacy & Security`**, scroll to the bottom, click **`Open Anyway`** next to `ordr_helper_mac.app`, and confirm with your password or Touch ID.
> - **Option 2 (One-line Terminal command — best if macOS says "damaged"):** After moving the app to **Applications**, open **Terminal**, paste the line below, and press `Enter`:
>   ```bash
>   xattr -cr /Applications/ordr_helper_mac.app
>   ```

### 2. How to Use In-Game
- **Auto Sync:** Keep the app running and start an ORDR match in Warcraft III — your owned units sync automatically (`LIVE`), bringing **craft-ready units** to the top. *(When out of game, left-click `+1` / right-click `-1` base units to practice builds.)*
- **Floating Overlay:** Press **`⌥⌘O`** to toggle the translucent overlay over Warcraft III, and **`⌥⌘T`** to toggle Click-Through mode.
- **Recipes & 1-Click Combine:** Click any unit to see missing base materials and the full recipe tree. Click **`⚒`** to copy or auto-type chat combine commands straight into the game.
- **Second Monitor:** Click **`Open in Browser`** in the control window to view the exact same live helper full-size in Safari or Chrome.

---

## 📸 More Screenshots

### Missing Materials, Recipe Tree & 1-Click Craft Commands
Click any unit to inspect missing base units, the step-by-step recipe tree, higher upgrade paths, skill descriptions, and `⚒` combine buttons.

![Unit Detail and Recursive Recipe Tree](docs/screenshots/helper-detail.png)

### Compact Control Window & Menu Bar App
Close the window to keep running quietly in your menu bar, with quick controls for opacity, chat macros, anti-fatal guard, and clear stats.

<p align="center">
  <img src="docs/screenshots/mini-window.png" alt="Compact Control Window" width="420">
</p>

---

## ✨ Key Features

- **🌐 Fully Standalone + Automatic New Map Detection**  
  Reads unit stats, recipes, and icons directly from your local Warcraft III `ORDR` map folder. Whenever a new map patch (e.g. `2.335`, `2.336`) is downloaded, it **updates automatically with zero app updates needed**.
- **🎯 Live Recipe Progress & Team Stat Bar**  
  Tier tabs, role filters (Magic / Physical / Armor Shred / Slow / Stun / Utility), instant search, favorites (`★`), and live combined Armor Shred & max Slow %.
- **🪟 Translucent Overlay, Quick Macros & ⚒ 1-Click Commands**  
  `⌥⌘O` overlay, `⌥⌘T` click-through, opacity slider (40–100%), customizable quick chat commands, and `⚒` clipboard copy or optional auto-typing (with macOS Accessibility permission).
- **🛡 Anti-Fatal & Anti-Disconnect Protection**  
  Prevents macOS sleep and Wi-Fi power-save disconnects while Warcraft III is running, monitors Warcraft III RAM to warn before fatal crashes (4–5 GB+), and flags Reforged HD risk & Mac multiplayer desync units (Legend Nami, Gaimon).
- **🏆 Automatic Clear History & Stats**  
  Automatically records clear times, final units, and save codes — with search, 1-click save code copy, CSV export, and optional Launch at Login.
- **🌍 Auto 4-Language UI**  
  Automatically matches your Mac's language (**Korean / English / Japanese / Simplified Chinese**), with a manual language switcher available anytime in the menu bar or helper header.

---

## ❓ FAQ

**Q. Do I need to update the app when a new ORDR map version comes out?**  
No! As soon as a new `ORDR` map is downloaded in Battle.net or placed in your Maps folder, the app automatically loads the updated recipes and icons.

**Q. Is it safe to use?**  
Yes. It is **100% read-only** — it never modifies game files or injects anything into Warcraft III.

**Q. What if it doesn't connect to Warcraft III?**  
Make sure both Warcraft III and this app are running under the same macOS account, restart Warcraft III, and click **`Rescan`** in the menu.

---

## Disclaimer

- This is an **unofficial, free open-source (MIT)** project and is not affiliated with Blizzard Entertainment or any third-party service.
- It operates strictly in **read-only mode** without modifying game files or game data.
- This software is not officially endorsed by Blizzard Entertainment; you use it at your own discretion.
