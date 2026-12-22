<p align="center">
  <a href="README.md">🇰🇷 한국어</a> ·
  <strong>🇺🇸 English</strong> ·
  <a href="README.ja.md">🇯🇵 日本語</a> ·
  <a href="README.zh.md">🇨🇳 简体中文</a>
</p>

# ordr_helper_mac — Warcraft III ORDR Helper for macOS

An ultra-lightweight macOS helper for **Warcraft III One Piece Random Defense (ORDR)**. With no website or login required, it automatically reads your live units and shows **craftable units, multi-goal build order, missing materials, and team stat changes** right over your game.

> ⬇️ **[Download ordr_helper_mac v0.7.0 for macOS (.zip)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.7.0/ordr_helper_mac.zip)** · [View Release Notes (v0.7.0)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/tag/v0.7.0)  
> macOS 14+ · Supports all Apple Silicon (M-series) & Intel Macs · Auto-switches Korean / English / Japanese / Simplified Chinese

![Live Multi-Goal Build Planner](docs/screenshots/helper-planner.png)

---

## 💡 Why use ordr_helper_mac?

- **🌐 Standalone + Auto New-Map Support** — Automatically reads units, recipes, and icons straight from your Warcraft III Maps folder. When newer `ORDR` map versions come out, it updates automatically with zero app updates needed.
- **🎯 Up to 3 Pinned Goals & Zero Wasted Materials** — Pin up to 3 target units to see the **best next craft**, deduplicated **shared missing basics**, and **protected starter counts (`🔒`, `−N`, `+N`)**. Accidental goal-breaking crafts trigger a red warning (`🎯−X%`) and a 2-second confirmation guard.
- **🪟 Compact In-Game HUD Overlay** — Press **`⌥⌘G`** to float a compact panel showing your 3 goals and **Top 5 craftables right now**, with full keyboard navigation so your battlefield stays unobstructed.
- **🛡 Real-Time Stat Alerts, Anti-Disconnect & Clear Tracker** — Warns you immediately if crafting drops your armor shred or slow, blocks Mac sleep/disconnects during matches, monitors high memory usage before crashes, and saves clear history automatically.

---

## ⚡ 1-Minute Install & Quick Start

### 1. Download & Install
1. **[Download ordr_helper_mac.zip (v0.7.0)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.7.0/ordr_helper_mac.zip)** and unzip it.
2. Move **`ordr_helper_mac.app`** into your Mac's **`Applications`** folder and open it.

> [!TIP]
> ### ⚠️ Seeing a macOS security warning on first launch? (One-time step)
> Because this is a free open-source app without a paid Apple developer signature, macOS may show **"Unidentified developer"**, **"Apple could not verify..."**, or **"App is damaged and can't be opened"**. *(The app is not damaged!)* Allow it **once** with either option below:
>
> - **Option 1 (System Settings):** Close the popup, open **`System Settings` → `Privacy & Security`**, scroll to the bottom, and click **`Open Anyway`**.
> - **Option 2 (One Terminal line — works even for the "damaged" popup):** After moving the app to `Applications`, open `Terminal`, paste this line, and press `Enter`:
>   ```bash
>   xattr -cr /Applications/ordr_helper_mac.app
>   ```

### 2. Essential In-Game Controls
- **Automatic Sync:** Keep the app running and start ORDR in Warcraft III — your owned units sync automatically (`LIVE`). *(Outside a game, left-click `+1` / right-click `-1` on common units to practice builds.)*
- **Global Shortcuts:** **`⌥⌘O`** Toggle Full Overlay · **`⌥⌘G`** Toggle Compact HUD · **`⌥⌘T`** Toggle Click-Through
- **Goals & Builds:** Click **`🎯`** on any unit to pin up to 3 goals · Open **`📚 Builds`** to save presets, share codes, or apply templates · Click **`⚒`** to copy or auto-type craft commands

---

## 📸 Features & Screenshots

### 1. Ultra-Compact HUD Overlay (`⌥⌘G`)
Tuck your **armor shred & slow totals, 3 goal progress bars with next-step `⚒`, and Top 5 craftable units** cleanly in a corner of the screen. Navigate effortlessly with arrow keys (`↑↓`), `Enter`, `1–3`, and `H`.

<p align="center">
  <img src="docs/screenshots/helper-hud.png" alt="Compact HUD Overlay" width="430">
</p>

### 2. Build Library, Share Codes & Smart Templates (`📚 Builds`)
Save favorite 3-goal builds, share them with friends via short **build codes (`ORDR1:...`)**, apply auto-generated **Physical/Armor Shred** or **Magic/Slow** templates for the current map, or restore any build from your past clears in one click.

![Build Library & Smart Templates](docs/screenshots/helper-library.png)

### 3. Team Stat Preview & Live Match Coach
Click any craftable unit to preview **before/after Armor Shred, Max Slow, and Stun changes** plus goal-material warnings before committing. During live matches, track **match elapsed time, best/average clear pace comparison, goal completion timestamps, and instant armor-shred/slow drop alerts**.

![What-if Team Stat Preview & Material Summary](docs/screenshots/helper-detail.png)

### 4. Mini Control Window, Anti-Disconnect Guard & Clear Records
Runs silently in the macOS menu bar even when closed. Control overlay/HUD modes, opacity (40–100%), quick chat commands (`-시야 160`, `-save`, etc.), **anti-fatal/disconnect protection**, **Mac multiplayer desync unit warnings**, and **automatic clear records & statistics** in one place.

<p align="center">
  <img src="docs/screenshots/mini-window.png" alt="Mini Control Window" width="420">
</p>

---

## ❓ FAQ

**Q. Do I need to reinstall the app when a new ORDR map version releases?**  
No! Just download or drop the new `ORDR` map into your Warcraft III Maps folder and the app automatically refreshes units, recipes, and icons.

**Q. Is this safe for my account?**  
Yes. It never modifies game files or alters gameplay — it works **100% read-only** solely to display helper information.

**Q. What if it says it isn't connected to the game?**  
Make sure Warcraft III and `ordr_helper_mac` run under the same macOS user account, restart Warcraft III, and click **`Rescan`** in the app menu.

---

## Notice & Disclaimer

- This is an **unofficial, free, open-source (MIT)** project and is not affiliated with Blizzard Entertainment or any third-party service.
- It operates strictly in **100% read-only mode** without modifying game files or game data.
- This software is not endorsed by Blizzard Entertainment; you are responsible for its use.
