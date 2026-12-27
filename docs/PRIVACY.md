# Privacy

Back to the [README](../README.md).

No telemetry, no account, and no bundled API keys. Here is everything GitViber does with the
network, your disk and your logins.

## The network

- The app talks to your git remotes and, for pull requests and issues, to GitHub.
- It checks for updates at launch, every few hours and when Settings → Updates opens: it asks
  GitViber's download mirror first (a Cloudflare Worker that hands out GitHub Releases' files) and
  GitHub Releases second. Nothing downloads until you choose to update. Turn the checks off in
  Settings → Updates.
- **Custom agents.** Drafts sent for rewriting, tests, manual tasks and scheduled requests use your selected CLI and may incur charges. Global installation shares the role folder with other tools. GitViber stores scheduled tasks and a copy of the role separately as plain text under `agent-schedules` in its configuration directory. Avoid secrets. Older preview skills may still contain a task in their metadata until you save them again. GitViber keeps each agent's latest answer as plain text under `agent-results` in its configuration directory; deleting the agent removes it. CLI providers can have their own history policies.
- **Website icons.** Choosing a website icon makes HTTPS requests to that site for standard icon files. GitViber drops the URL path, query and fragment and stores a resized PNG locally.
- Commit messages, guided reviews and Ask Agent go wherever the agent CLI you picked (`claude`,
  `codex`, …) sends them.
- **Voice dictation (opt-in, off by default).** When you enable Voice in `Settings → Voice` and
  provide your own Gemini API key (or set `GEMINI_API_KEY`), audio is captured and streamed
  directly to Google's Gemini API only while you are actively recording. In Smart style the text is
  sent to Gemini once more for cleanup, and if the stream misses words the recording is sent with
  storage turned off. The key travels in a request header, never in a URL. Saved keys are encrypted
  at rest with AES-256-GCM inside GitViber's app data directory (never in `settings.json`, git
  repositories, or logs), always masked in the UI, and Gemini keys (`AIza…`, `?key=…`) are
  redacted from `errors.log`.

## Your computer

The status bar reads how busy your computer's CPU and memory are and how much disk is free. While
the pointer is on those numbers it also reads the names, CPU and memory of your running programs, to
list the heaviest. Never their command lines, nor the titles your shells and programs give their
terminals. Nothing of it is written down or sent anywhere.

## Your GitHub login

GitViber has no sign-in of its own. It borrows a login you already have, the GitHub CLI
(`gh auth token`) first, then git's stored github.com credential, and keeps the token in memory.

## Unsaved text and settings

- What you type in a file, a diff or a note and haven't saved is kept as plain text in GitViber's
  configuration directory, so a quit or a crash doesn't lose it. Saving or discarding removes it.
  Unsaved text of files that hold secrets by their name (`.env`, private keys, `.npmrc`…) is never
  written there: GitViber asks before closing them.
- Before a new version first runs, GitViber copies its settings and unsaved text to `backups` there
  and keeps five copies. API keys and saved browser logins are left out.
- The settings, unsaved text and answers GitViber writes there are readable by you alone.

## Logs and diagnostics

- Errors, including every error message the app shows you (a failed push's git output, say), go to
  a local file and nowhere else: `~/Library/Logs/app.gitviber.desktop/errors.log` on macOS,
  `~/.local/share/app.gitviber.desktop/logs/` on Linux, or Help → Show Logs. Logins in URLs and
  GitHub tokens are blanked out.
- Help → Copy Diagnostics copies only the versions of GitViber, the OS, git and `gh`, for you to
  paste into a bug report.

## Content from the web

- Markdown from GitHub is drawn by the app itself, not shown as a web page, so nothing in it runs.
- An image hosted outside GitHub becomes a link naming its host, so it loads only if you click it.

## Obsidian

To show your vault, GitViber reads Obsidian's own list of vaults on your disk. It never touches the
vault's `.obsidian` folder.

## Browser tabs

- Tabs keep their own cookies, site storage and cache, and load pages straight from where they're
  served. Your other browsers' sign-ins don't carry over. On macOS 13 they keep them only until
  you quit.
- Settings → Browser → Clear Browsing Data empties them.

## When agents use the browser

Off until you turn it on in Settings → Browser (macOS, and Linux with WPE WebKit 2.54+).

- **Tabs.** An agent's tabs each keep their cookies in memory, apart from yours, unless the agent
  asks for yours.
- **Private handoff (`tab show --wait` and `--show`).** When an agent opens a tab for you or hands
  one over for a sign-in, 2FA or CAPTCHA, the tab enters strict private mode: agent reads, actions,
  session commands and network recording are paused until you click "Done — give back to agent".
- **Sensitive fields and redaction.** Passwords, OTP/2FA, payment cards, API keys and
  `data-sensitive` inputs are masked in snapshots and read-backs, `--secret <ENV>` fills secrets
  from the environment without echoing them, and standalone JWTs, provider API keys,
  `Bearer`/`Basic` credentials, cookies and WebSocket auth headers are redacted from agent output
  unless `--reveal` is passed.
- **Confirmation prompts.** By default, the agent skill asks before irreversible actions on external
  sites; Settings → Browser → Skip confirmation prompts stays off unless you opt in.
- **Your clipboard.** An agent never reads or writes it, and a page in its tab can't read it. A
  page's own Copy buttons write to a clipboard of the tab's instead: GitViber replaces the page's
  copy commands in every frame of the tab, and the page can't see how. That stops ordinary pages,
  not one written to get around it: WebKit lets a page copy during a click, an agent's click is
  real input, and nothing native refuses a page's write. So don't point an agent at a page you
  wouldn't click on yourself. Once you click or type in a tab it's yours, and its pages copy as
  they would in any browser.
- **Saved sessions.** Logins an agent saves with `gitviber browser session save`, their cookies and
  site storage, are kept in the app's data folder, readable by you alone, and never printed or sent
  anywhere. Clear Browsing Data deletes them too. A page's IndexedDB is saved only when the agent
  adds `--indexeddb`, and a page that keeps a CryptoKey there can make macOS ask for your login
  keychain's password once, when it is read.
- **Request log.** An agent's tab logs the requests its page makes, headers and bodies included, in
  memory only and only in agents' tabs, for its agent to read.
- **What the agent reads goes where the agent sends it.** A page's text, the elements you pick,
  console lines and requests included.
- **The skill.** GitViber writes a `gitviber-browser` skill for Claude Code and Codex only while
  agent control and its setting are on, and only for an agent that's installed. Your own skill of
  that name is never touched.
- **The socket.** GitViber's terminals reach the browser through a socket on your computer only, in
  a folder only you can enter, that only GitViber's own terminals have the keys to. Until you let
  agents use the browser it answers nothing but `tab new --show`, a page opened for you. Each
  pane's key reaches only that pane's tabs, so an agent that changes which pane it says it's in
  gets nowhere. Another program running as you can still read a pane's key from its environment
  (`ps -E`), as it could read anything else of yours.
