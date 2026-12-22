<p align="center">
  <a href="README.md">🇰🇷 한국어</a> ·
  <strong>🇺🇸 English</strong> ·
  <a href="README.ja.md">🇯🇵 日本語</a> ·
  <a href="README.zh.md">🇨🇳 简体中文</a>
</p>

# ordr_helper_mac — Warcraft III ORDR Helper for macOS

An ultra-lightweight macOS helper for **Warcraft III: Reforged — One Piece Random Defense (ORDR)**. With no website or login required, it automatically reads your live units, **gold, and lumber** to display **affordable crafts, multi-goal build plans, missing materials & resource costs, and team stat changes** right over your game — and **automatically backs up and restores your ORDR saves** to protect against crashes or data loss.

> ⬇️ **[Download ordr_helper_mac v0.8.1 for macOS (.zip)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.8.1/ordr_helper_mac.zip)** · [View Release Notes (v0.8.1)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/tag/v0.8.1)  
> macOS 14+ · Supports all Apple Silicon (M-series) & Intel Macs · Auto-switches Korean / English / Japanese / Simplified Chinese

![Live Multi-Goal Build Planner](docs/screenshots/helper-planner.png)

---

## ⚡ 1-Minute Install & Quick Start

### 1. Download & Install
1. **[Download ordr_helper_mac.zip (v0.8.1)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.8.1/ordr_helper_mac.zip)** and unzip it.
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
- **Automatic Sync:** Keep the app running and start ORDR in Warcraft III — your owned units, **gold, and lumber** sync automatically (`LIVE`). *(Outside a game, click common units and `🪙/🪵 Sim Res` to practice builds & budgets.)*
- **Global Shortcuts:** **`⌥⌘O`** Toggle Full Overlay · **`⌥⌘G`** Toggle Compact HUD · **`⌥⌘T`** Toggle Click-Through
- **Goals & Builds:** Click **`🎯`** on any unit to pin up to 3 goals · Open **`📚 Builds`** to save presets, share codes, or apply templates · Click **`⚒`** to copy or auto-type craft commands
- **Save Protection:** Every time ORDR saves your progress, a healthy snapshot is backed up automatically on your Mac. Optionally pick a **Google Drive, Dropbox, OneDrive, or external drive** folder in **`Manage Backups`** for automatic extra copies.

---

## 💡 Why use ordr_helper_mac?

- **🌐 Standalone + Auto New-Map Support** — Automatically reads units, recipes, and icons straight from your Warcraft III Maps folder. When newer `ORDR` map versions come out, it updates automatically with zero app updates needed.
- **🎯 Up to 3 Pinned Goals + Live Gold & Lumber Checks** — Pin up to 3 target units to see the **best next craft**, deduplicated **missing basics & total wood/gold costs**, and **protected starter counts (`🔒`, `−N`, `+N`)**. Crafts that break a goal's materials or resources trigger a red warning and 2-second confirmation.
- **🪟 Compact In-Game HUD Overlay** — Press **`⌥⌘G`** to float a compact panel showing your 3 goals and **Top 5 craftables right now**, with full keyboard navigation so your battlefield stays unobstructed.
- **💾 Automatic ORDR Save Backup & 1-Click Restore** — Protects your save against mid-save crashes, corruption, or Mac resets by automatically keeping the **latest 10 healthy snapshots per account**, plus optional mirroring to your own Google Drive, Dropbox, OneDrive, or external drive folder.
- **🛡 Real-Time Stat Alerts, Anti-Disconnect & Clear Tracker** — Warns you immediately if crafting drops your armor shred or slow, blocks Mac sleep/disconnects during matches, monitors high memory usage before crashes, and saves clear history automatically.

---

## 📸 Features & Screenshots

### 1. Ultra-Compact HUD Overlay (`⌥⌘G`)
Tuck your **live gold & lumber, armor shred & slow totals, 3 goal progress bars with next-step `⚒`, and Top 5 craftable units** cleanly in a corner of the screen. Navigate effortlessly with arrow keys (`↑↓`), `Enter`, `1–3`, and `H`.

<p align="center">
  <img src="docs/screenshots/helper-hud.png" alt="Compact HUD Overlay" width="430">
</p>

### 2. Automatic ORDR Save Backup & 1-Click Restore (New!)
Automatically verifies and backs up complete ORDR save sets on your Mac whenever the game saves. Optionally select any **Google Drive, Dropbox, OneDrive, or external disk** folder for server-free cloud mirroring — and restore any past point in **one click** *(automatically taking a safety backup of your current save first)*.

<p align="center">
  <img src="docs/screenshots/save-backup.png" alt="Save Backup Manager Window" width="620">
</p>

### 3. Build Library, Share Codes & Smart Templates (`📚 Builds`)
Save favorite 3-goal builds, share them with friends via short **build codes (`ORDR1:...`)**, apply auto-generated **Physical/Armor Shred** or **Magic/Slow** templates for the current map, or restore any build from your past clears in one click.

![Build Library & Smart Templates](docs/screenshots/helper-library.png)

### 4. Live Gold & Lumber Affordability + Team Stat Preview
Click any unit to check **per-recipe gold & lumber readiness (`✓` / exact deficit)**, full sub-tree remaining craft costs, and **before/after Armor Shred, Max Slow, and Stun changes** before committing. During live matches, track **elapsed time, best/average clear pace, goal timestamps, and instant armor-shred/slow drop alerts**.

![What-if Team Stat Preview & Material Summary](docs/screenshots/helper-detail.png)

### 5. Mini Control Window, Anti-Disconnect Guard & Clear Records
Runs silently in the macOS menu bar even when closed. Control overlay/HUD modes, opacity (40–100%), quick chat commands, **anti-fatal/disconnect protection**, **Mac multiplayer desync unit warnings**, **save backup status**, and **automatic clear records & statistics** in one place.

<p align="center">
  <img src="docs/screenshots/mini-window.png" alt="Mini Control Window" width="420">
</p>

---

## ❓ FAQ

**Q. Do I need to reinstall the app when a new ORDR map version releases?**  
No! Just download or drop the new `ORDR` map into your Warcraft III Maps folder and the app automatically refreshes units, recipes, and icons.

**Q. Are my saves uploaded to any third-party server?**  
Never. There are no accounts and no external servers. Backups are stored locally on your Mac, and only mirrored to an extra folder you explicitly choose (such as your own Google Drive, Dropbox, OneDrive, or external drive).

**Q. Is this safe for my account?**  
Yes. During gameplay it never modifies game files or alters game memory — it works strictly **read-only** to display helper info. *(Save Restore only updates your save folder when you explicitly confirm a restore.)*

**Q. What if it says it isn't connected to the game?**  
Make sure Warcraft III and `ordr_helper_mac` run under the same macOS user account, restart Warcraft III, and click **`Rescan`** in the app menu.

---

## Notice & Disclaimer

- This is an **unofficial, free, open-source (MIT)** project and is not affiliated with Blizzard Entertainment or any third-party service.
- Live game tracking operates strictly in **read-only mode** without modifying game files or game memory; Save Restore only writes to your save folder when explicitly confirmed by you.
- This software is not endorsed by Blizzard Entertainment; you are responsible for its use.
