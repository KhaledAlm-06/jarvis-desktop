# J.A.R.V.I.S. Desktop

A hybrid **Spotlight + Voice AI Assistant** for Windows powered by a local SQLite FTS5 file & content index and the Gemini Interactions API (`@google/genai`).

## Supercomputer Capabilities

- **Global Hotkey Spotlight HUD**: Press `Alt+Space` (toggle show/hide) anywhere on Windows, or `Control+Shift+Space` to launch straight into voice listening.
- **Voice Commands & Human Neural Speech**: Press `Ctrl+M` or click the mic for speech-to-text, with Gemini 3.8 Neural TTS replies (`Algieba`, `Charon`, `Umbriel`, etc.).
- **Instant Local File & Content Search**: Background Worker Thread indexes Desktop, Documents, Downloads, Pictures, Music, Videos, and project folders into SQLite FTS5 with live `fs.watch`.
- **Screen Vision**: Click the eye icon (or press `Ctrl+Shift+S`, or ask *"Look at my screen..."*) to capture your active monitor and analyze errors, code, charts, or UI with Gemini.
- **GitHub Integration**: List repos, commits, notifications, issues/PRs, and create issues or post comments (approval-gated).
- **Apple Music & Now Playing**: Check what's playing in Apple Music/Spotify/browser via Windows SMTC (`get_now_playing`), search the Apple Music catalog, and open songs/albums directly in Apple Music.
- **Gmail & Google Calendar**: Search/read emails, draft or send replies (with Approve-to-Send preview), check upcoming calendar events, and schedule new events.
- **Live Web Search & Browser Control**: Google Search grounding (`web_search`), webpage reader (`fetch_webpage`), and opening links in your browser (`open_url`).
- **Windows Desktop, Media & Timers**: Play/pause/skip tracks, mute or adjust volume, launch apps (Spotify, Chrome, VS Code, Terminal, etc.), focus/minimize/maximize/close windows, clipboard control, and background timers/reminders with Windows notifications.
- **Approval Gate & Undo Backups**: Reading/searching/media/timers run freely; writing/editing/deleting files, PowerShell commands, closing windows, creating/sending emails, and scheduling calendar events pause for explicit **Approve (`Ctrl+Y`) / Reject (`Ctrl+N`)** confirmation with automatic backups and an audit log.

## Setup & Launch

1. Double-click `Launch-Jarvis.vbs` (silent background launch) or run:
   ```powershell
   npm run dev
   ```
2. Open **Settings** (gear icon) and add your **Gemini API Key** from Google AI Studio.
3. **(Optional) Connect GitHub**:
   - Generate a fine-grained Personal Access Token at https://github.com/settings/tokens?type=beta (or click **Get Token ↗** in Settings) and paste it into **GitHub Personal Access Token** → **Test** → **Save Settings**.
4. **(Optional) Connect Gmail & Google Calendar**:
   - In Google Cloud Console → **APIs & Services** → enable **Gmail API** and **Google Calendar API**.
   - Under **Credentials**, create an **OAuth client ID** of type **Desktop app**.
   - In J.A.R.V.I.S. Settings → **Google Account**, click **Import JSON** (or paste the Client ID & Secret) → click **Connect Google** and sign in in your browser.

## Shortcuts

- `Alt+Space`: Toggle J.A.R.V.I.S. HUD (press once to open, again to hide)
- `Control+Shift+Space`: Open HUD and start listening
- `Ctrl+M`: Toggle microphone while HUD is open
- `Ctrl+Shift+S`: Look at my screen (Screen Vision)
- `Ctrl+L`: Start a new conversation
- `Ctrl+Y` / `Ctrl+N`: Approve or Reject pending action
- `Esc`: Dismiss HUD

## AJAZZ Stream Dock Plugin

J.A.R.V.I.S. Desktop exposes a loopback-only HTTP bridge (`127.0.0.1:47621`) and ships a Stream Dock plugin (`streamdock-plugin/com.jarvis.desktop.sdPlugin`) compatible with **Stream Dock AJAZZ Global** / MiraBox / HotSpot Stream Dock software:

- **Wake J.A.R.V.I.S.**: Shows the HUD and immediately starts voice listening (configurable to HUD-only or Custom Prompt in Property Inspector).
- **Toggle HUD**: Shows or hides the J.A.R.V.I.S. HUD.
- **Screen Vision**: Wakes J.A.R.V.I.S. and inspects your active display.
- **Stop J.A.R.V.I.S.**: Cancels active speech, voice recording, or replies.

Run `install-streamdock-plugin.cmd` (or `npm run install:streamdock`), then restart Stream Dock AJAZZ and drag actions from the **J.A.R.V.I.S.** category onto your keys.
