<p align="center">
  <a href="README.md">🇰🇷 한국어</a> ·
  <strong>🇺🇸 English</strong> ·
  <a href="README.ja.md">🇯🇵 日本語</a> ·
  <a href="README.zh.md">🇨🇳 简体中文</a>
</p>

# ordr_helper_mac — ORDR Mix Helper for Mac

> ⬇️ **[Download ordr_helper_mac v0.5.1 for Mac (.zip)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.5.1/ordr_helper_mac.zip)** · [View Release Notes (v0.5.1)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/tag/v0.5.1)  
> macOS 14+ · Apple Silicon (M1–M4) & Intel · Auto-switches Korean / English / Japanese / Chinese

An ultra-lightweight, Mac-native **One Piece Random Defense (ORDR)** mix helper for Warcraft III.

No external website or account login required. It automatically reads units, recipes, and portraits directly from the `ORDR` map on your Mac and shows **what you can craft right now and what materials are missing** in real time.

---

## Screenshots

### 1. Live Mix Helper Dashboard
Automatically tracks every unit you own in-game and brings **craft-ready units** to the top. Browse by tier tabs, filter by role (Magic / Physical / Armor Shred / Slow / Stun / Utility), search instantly, and monitor your team's **total armor shred and max slow** at a glance.

![Live Mix Helper Main View](docs/screenshots/helper-main.png)

### 2. Missing Materials, Recipe Tree & 1-Click Craft Commands
Click any unit to inspect **missing base units**, the **full step-by-step recipe tree**, **higher upgrade paths**, and **skill descriptions**. For chat-combined units, click `⚒` to copy or auto-type the combine command straight into Warcraft III.

![Unit Detail and Recursive Recipe Tree](docs/screenshots/helper-detail.png)

### 3. Compact Control Window & Menu Bar App
Launch the app for a clean status window, or close it to keep running quietly in your macOS menu bar.

<p align="center">
  <img src="docs/screenshots/mini-window.png" alt="Compact Control Window" width="420">
</p>

---

## Key Features

### 1. Fully Standalone + Automatic New Map Detection
- Works completely offline with no website, browser login, or account needed.
- Automatically reads unit stats, recipes, and icons straight from your local Warcraft III `ORDR` map folder.
- Whenever a new map patch (e.g. `2.335`, `2.336`) is downloaded, the app **automatically detects and switches to the latest map** — no app update required.

### 2. Real-Time Unit Tracking & Offline Practice Mode
- Counts your common and upgraded units live during a match and calculates exact recipe completion (%).
- **Live Team Stat Bar:** Displays combined Armor Shred, maximum Movement Slow %, Stun & Utility unit counts, Five Elders, and Banned units.
- **Instant Search & Favorites:** Search by unit name, command, or skill keyword, and pin favorite builds with `★`.
- **Offline Simulation:** Even when Warcraft III is closed, left-click (`+1`) / right-click (`-1`) common portraits to plan and practice builds anytime.

### 3. Floating Translucent Overlay & Quick Chat Macros
- **`⌥⌘O` (Option + Command + O):** Instantly toggle a floating translucent overlay on top of Warcraft III (uses almost no extra memory when closed).
- **`⌥⌘T` (Option + Command + T):** Enable **Click-Through mode** so mouse clicks pass straight through the overlay into the game.
- Adjustable **opacity (40–100%)** with automatic window position and size memory.
- **Quick Chat Bar:** 1-click buttons for common ORDR commands (`-시야 160`, `-시야 180`, `-조합`, `-save`, `-확률`), fully customizable.

### 4. ⚒ 1-Click Combine Commands
- **Default Mode (No permissions needed):** Clicking `⚒` copies the combine command (e.g. `rebecca`) to your clipboard — just press `Enter → Ctrl+V → Enter` in game.
- **Auto-Type Mode (Optional):** Enable `⚒ Auto Chat Input` and grant macOS Accessibility permission to automatically type combine commands into Warcraft III with a single click.

### 5. 🛡 Anti-Fatal & Anti-Disconnect Protection
- **Prevents Mid-Game Disconnects:** Automatically blocks macOS sleep, App Nap, and Wi-Fi power-saving throttling while Warcraft III is running so long matches don't drop from Battle.net (automatically turns off when the game closes).
- **Live Warcraft III Memory Watchdog:** Monitors Warcraft III's memory usage during back-to-back games and warns you in advance when usage reaches fatal-risk levels (4–5 GB+) so you can restart before crashing.
- **Risk Setting & Mac Desync Alerts:** Alerts you if full Reforged HD graphics (a common fatal cause) is enabled, and flags units known to cause Mac multiplayer desyncs (Legend Nami, Gaimon).

### 6. 🏆 Automatic Clear History & Stats · 🌐 4-Language Auto UI
- Automatically saves your clear time, final unit lineup, and save code whenever you win a match (manual save button also included).
- View total clears, fastest/average clear times, filter by date or unit, copy save codes in 1 click, and export to CSV.
- Optional **Launch at Login** toggle keeps the helper ready quietly in your menu bar whenever your Mac starts.
- **🌐 Auto 4-Language UI:** Menus, status window, history viewer, and the mix helper automatically follow your Mac's system language (**Korean / English / Japanese / Simplified Chinese**), with a manual language switcher available anytime.

---

## Installation & Getting Started

1. Click **[Download ordr_helper_mac.zip (v0.5.1)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.5.1/ordr_helper_mac.zip)** and unzip the file.
2. Move **`ordr_helper_mac.app`** into your **Applications** folder and open it.
3. Launch Warcraft III and start an ORDR match — it connects automatically. Press **`⌥⌘O`** in-game for the floating overlay, or click **Open in Browser** to view it full-size on a second monitor.

> [!TIP]
> ### ⚠️ If macOS Shows a Security Warning on First Launch
> Because this is a free indie app without a paid Apple Developer signature, macOS may show **"Unidentified developer"**, **"Apple cannot check it for malicious software"**, or **"is damaged and can't be opened"** on first launch. *(The file is not actually damaged!)* Allow it **just once** using either method below:
>
> - **Option 1 (System Settings):** Close the popup, open **`System Settings` → `Privacy & Security`**, scroll to the bottom, click **`Open Anyway`** next to `ordr_helper_mac.app`, and confirm with your password or Touch ID.
> - **Option 2 (One-line Terminal command — best if macOS says "damaged"):** After moving the app to **Applications**, open the **Terminal** app, paste the line below, and press `Enter`:
>   ```bash
>   xattr -cr /Applications/ordr_helper_mac.app
>   ```

---

## FAQ

**Q. Do I need to reinstall the app when a new ORDR map version comes out?**  
No! Once the new `ORDR` map is downloaded in Battle.net or placed in your Maps folder, the app automatically loads the updated units, recipes, and icons.

**Q. Is it safe to use?**  
Yes. It is **100% read-only** — it never modifies game files or injects anything into Warcraft III.

**Q. Can I use it on a second monitor?**  
Yes! Click **Open in Browser** in the control window to open the exact same live helper in Safari or Chrome at any window size.

**Q. What if it doesn't connect to Warcraft III?**  
Make sure both Warcraft III and this app are running under the same macOS user account, restart Warcraft III, and click **Rescan** in the menu.

---

## Disclaimer

- This is an **unofficial, free open-source (MIT)** project and is not affiliated with Blizzard Entertainment or any third-party service.
- It operates strictly in **read-only mode** without modifying game files or game data.
- This software is not officially endorsed by Blizzard Entertainment; you use it at your own discretion.
