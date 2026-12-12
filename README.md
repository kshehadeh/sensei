# sensei

Help and screenshots: [sensei.iwonderdesigns.com](https://sensei.iwonderdesigns.com).

A Rust CLI and full-screen terminal workspace:

- **[Recording](#recording)** captures macOS system playback, microphone input, or
  both into one WAV file, and transcribes it on your Mac. No account, cloud
  service, or virtual audio driver is required.
- **[Secrets](#secrets)** keeps files, folders, and text in 1Password, so your other
  computers can use them.
- **[Notes](#notes)** keeps markdown notes in Notion and only shows notes in the
  database it manages.
- **[Agent memory](#agent-memory)** gives MCP clients a local, encrypted store
  for preferences and project decisions, with semantic search.

Recording works on macOS only. Secrets and notes work on macOS and Linux, and are
built but less tested on Windows.

## Requirements

To record:

- macOS 15 or newer, with a logged-in desktop and an available display.
- System capture permission, plus microphone permission when recording input.

To use secrets:

- The [1Password CLI](https://developer.1password.com/docs/cli/get-started/) and an
  account it can sign in to.

To use notes:

- A Notion [internal integration token](https://developers.notion.com/guides/connections-and-tokens/internal-connections),
  and a page you have shared with that integration. Setup creates a database
  named `Sensei` under that page.

To build:

- Rust 1.88 or newer, Xcode Command Line Tools, and CMake.

```sh
brew install rust cmake
# If Apple's command-line tools are not installed:
xcode-select --install
```

## Build and run

From this directory:

```sh
cargo build --release --locked
./target/release/sensei --help
./target/release/sensei
./target/release/sensei devices
./target/release/sensei record
```

To install it on your PATH:

```sh
cargo install --path . --locked
```

Cargo normally installs to `~/.cargo/bin`; add that directory to your PATH if
needed. Use a stable executable location for permissions, rather than switching
between debug and release binaries.

Run `sensei update` to install a newer stable release from
[GitHub](https://github.com/kshehadeh/sensei/releases), or `sensei update --check`
to compare versions without installing anything.

- For Homebrew installs, Sensei runs `brew update` and `brew upgrade` using
  the Homebrew that owns the executable, then verifies the installed version.
  The cask must be available in the tap.
- For Cargo installs, Sensei rebuilds the published Git tag with Cargo in the
  same install root. This requires the Rust build tools listed above. On
  Windows, Cargo starts after Sensei exits so it can replace the executable.
- For standalone binaries, Sensei downloads the release archive for its
  platform, verifies its SHA-256 digest, and replaces the executable in place.
  The installation folder must be writable.

Development builds with a Git commit or snapshot version show the latest
release without replacing the local build.

## Agent memory

Configure your MCP client to launch Sensei as a local stdio server. For clients
that use an `mcpServers` configuration, add:

```json
{
  "mcpServers": {
    "sensei-memory": {
      "command": "sensei",
      "args": ["mcp"]
    }
  }
}
```

Use the absolute path to the binary if the client doesn't inherit your `PATH`.
The server uses the same encrypted `sensei.db` and catalog key as the rest of
Sensei. The first embedding operation downloads the small English
`BAAI/bge-small-en-v1.5` embedding model from Hugging Face. The model is cached
under `~/.config/sensei/models` by default; `FASTEMBED_CACHE_DIR` or `HF_HOME`
can override that location. Memory text and queries stay local during embedding.

| Tool | Arguments |
| --- | --- |
| `memory_add` | `text` and an optional project `scope`. Returns `id` and `revision`. |
| `memory_search` | `query`, optional `scope`, and optional `limit` (1–20, default 5). Searches the named project plus global memories. Without a scope, searches global memories only. |
| `memory_update` | `id`, last observed `revision`, and replacement `text`. Keeps the same scope and returns the new revision. |
| `knowledge_search` | `query`, optional `sources` array, `connection` and `limit` (1–20, default 5). Returns the best passage per matching item and a `partial` flag. |
| `memory_delete` | `id` and last observed `revision`. |

Ask your agent to save a specific preference or decision, then ask it to find
that memory later using different wording. Keep memories short (up to 1,000
UTF-8 bytes). Project scope is a search filter within the local catalog. If an
edit or deletion reports a stale revision, search again before retrying.

### Search notes, transcripts and vault metadata

Open **Settings → Memory** in the workspace. Use ↑/↓ to select a source
and Space to toggle it. All sources start disabled. Enabling a source gives
every connected Sensei MCP client access to its search results across projects.
Review vault titles and tags for sensitive information before enabling a vault.

Sensei stores local embeddings and references in the encrypted catalog.
Note excerpts are fetched live from Notion. Transcript results include
timestamps. Vault indexing uses only item titles, categories and tags from
the item listing. Disabling a source erases its index and preserves originals
and explicit memories.

Press **s** to sync or **r** to rebuild the selected source. Uppercase
**S** and **R** apply to all enabled sources. The interval row cycles through
5, 15 (default), 30 and 60 minutes and manual mode. While the TUI or MCP
server runs, a worker processes queued changes and checks for external edits
when due. Manual mode still processes changes queued by Sensei.
External changes may be missing or stale until the next successful sync.
Use the CLI for an immediate sync without leaving a server running.

```sh
sensei memory index status
sensei memory index enable transcripts
sensei memory index enable notes --connection work
sensei memory index enable secrets --connection personal
sensei memory index configure --interval 30m
sensei memory index configure --manual
sensei memory index sync
sensei memory index rebuild notes --connection work
sensei memory index disable secrets --connection personal
```


### Proactive recall

Connect each agent to Sensei MCP first. Run `sensei memory setup` in a
terminal to choose among supported agents found on `PATH`. Use ↑ and ↓ to
browse, Space to toggle, Enter to confirm or Esc to cancel. Typing filters
the list and keeps previous selections. Only checked files are updated.

```sh
sensei memory setup --dry-run
sensei memory setup
sensei memory setup --agent codex --agent claude
```

For scripts, use `--agent` with one or more names (also accepts a comma-separated
list), or `--file PATH` for a custom Markdown file. Both skip detection.

| Agent | Default instructions file |
| --- | --- |
| `claude` | `~/.claude/CLAUDE.md` |
| `codex` | `~/.codex/AGENTS.md` |
| `gemini` | `~/.gemini/GEMINI.md` |
| `droid` | `~/.factory/AGENTS.md` |
| `copilot` | `~/.copilot/copilot-instructions.md` |
| `opencode` | `~/.config/opencode/AGENTS.md` |

Run setup again to refresh the section. Remove the section
including both HTML markers to uninstall the file guidance.

Start a fresh agent session to load the instructions. The MCP server also
encourages agents to search before asking for known details and when prior
work or preferences matter. The agent decides when to search.

By default the installed instructions require explicit requests for changes.
Use `sensei memory setup --auto-save` to authorize the agent to save durable,
explicitly stated preferences and decisions. Run setup without that flag to
restore the default. These are agent instructions. The MCP server does not
enforce the save policy or register itself with the client.

## Recording

### Terminal workspace

Run `sensei` (or `sensei tui`) in an interactive terminal to open the Ratatui
workspace. The header shows **Recording**, [**Secrets**](#secrets-tab),
[**Notes**](#notes-tab) and [**Settings**](#search-notes-transcripts-and-vault-metadata).
The red `● REC` clock stays visible across tabs while capturing.
Recordings are listed on the left with their length and date; the selected
recording's details and metadata are on the right. Below 84 columns the panes
stack vertically, and below 60×16 the workspace asks you to resize. The footer
shows the keys available in the current context; press `?` for the full list.

Feedback depends on severity:

- Successes and info (`✓ Metadata saved`) appear as a small toast in the
  bottom-right corner and disappear after four seconds.
- Warnings and errors appear above the key hints with a solid `! WARNING` or
  `✗ ERROR` label and stay until your next action.
- If a recording fails, including immediately at start, a red
  **RECORDING FAILED** banner replaces the recording banner with the source and
  the reason, and the header shows `✗ recording failed`. It stays while you
  browse; press `n` to try again or `x` (or Esc) to dismiss it.
- If the catalog cannot be opened, the Recording tab shows the reason instead of
  closing Sensei; fix the problem and press `r` to try again.

Colors follow your terminal palette and are never the only signal: every state
also has a symbol or label. Set `NO_COLOR=1` (or use `TERM=dumb`) for a
monochrome theme that uses bold, dim, and reverse video instead.

In terminals with mouse support, left-click a feature tab to switch to it or
left-click a list item to select it. In a picker, press Enter to confirm the selection.

| Key | Action |
| --- | --- |
| ? | Show all keyboard shortcuts |
| Tab / Shift+Tab | Next / previous feature tab |
| ↑ / ↓ or k / j | Select a recording |
| Home / End or g / G | First / last recording |
| n | Choose sources; Tab to set an optional name; Enter (or 1–3 on sources) starts recording |
| e | Rename the selected recording (display name only) |
| d / Delete | Confirm moving selected audio to Trash and removing its catalog entry and metadata |
| s | Stop capture and finalize the WAV |
| x | Dismiss a recording failure banner |
| a | Add or update a custom metadata key/value pair on the selected recording |
| t | Transcribe the selected WAV or view its saved transcript |
| c | Copy the full timestamped transcript while viewing it |
| p | Copy the transcript note without timestamps while viewing it |
| i | Import a WAV by path (no copy or move) |
| r | Refresh library: discover recordings in the recordings folder |
| PgUp / PgDn | Scroll recording details |
| q / Ctrl+C | Quit; during capture, confirm stopping and saving first |
| Esc | Cancel a dialog, dismiss a failure banner, or quit when neither is open |

Input fields everywhere support the usual editing keys: arrows, Home/End, and
Alt or Ctrl with ←/→ to move by word; Backspace, Delete, Ctrl+W to delete a word,
and Ctrl+U to clear the field. Line breaks around a paste are dropped, and pasted text never
triggers shortcuts in terminals that support bracketed paste. Tab switches fields; Enter advances from key to value, then saves.
Ctrl+S also saves metadata. Metadata is displayed in the right details pane.
Use `a` with an existing key to update its value. There is no separate metadata
manager or shortcut for deleting individual entries. Metadata changes never
modify the audio file.

**Refresh library** (`r`) reloads the catalog and discovers default-named Sensei
WAVs in the [recordings folder](#recordings-folder).

Names are stored in the catalog, not in the WAV or file name. Clear a name to
show the file name again. Deletion requires `y`; Enter does not confirm it.
Audio can be restored from Finder's Trash, but removed metadata is not restored.
Missing files can be removed from the catalog. Files being recorded cannot be deleted.

TUI recordings use the default microphone, recordings folder, and six-hour
limit. Use the CLI flags below for a custom device, path, or duration. Capture
runs independently of rendering, so browsing and annotation remain available
while recording. macOS permission prompts may still require a response before
capture starts or a pending stop can finish.

### Transcription

Select a saved or imported WAV and press `t` to transcribe it with Apple's
on-device Speech framework. When it finishes, press `t` again to open the
timestamped transcript. Use the arrow keys or PgUp/PgDn to scroll. Press `c`
to copy the entire timestamped transcript to the system clipboard, or `p` to
copy its plain-text note. Each transcript has a note in the encrypted catalog,
linked to the recording. Existing transcripts get notes automatically on upgrade.

Live transcription is off by default. In the new-recording source picker
(`n`), press `t` before starting to enable it for that recording. The preview
updates during capture, and the finalized transcript is saved with the
recording. If transcription fails, you can try again on the saved WAV.

Transcription needs macOS 26 or later, a supported Mac, and an Apple speech
model for your preferred system language. The first request may download that
model; audio is processed on-device. Sensei shows why the action is disabled
when Apple transcription is unavailable. Saved transcripts remain readable
without the service. Builds made with a macOS SDK older than 26 disable
transcription.

### Recordings folder

Sensei scans `~/.config/sensei/recordings` on startup and refresh, and saves new
recordings there by default. To use a different folder, create
`~/.config/sensei/config.toml` with:

```toml
recordings_dir = "~/Audio Recordings"
```

Set `SENSEI_CONFIG` to use a different settings file. Paths can be absolute or
relative to your home directory. Press `r` to pick up
the change in an open workspace. The folder is created when you first record to
it. Existing catalog entries and files stay in place; use `i` to import an
uncataloged WAV from another folder. The CLI `--output` flag still overrides
the destination for an individual recording.

### Stop when nobody is talking

New CLI and workspace recordings save and stop after 10 consecutive minutes
without detected speech. Speech on any selected source resets the timer, which
starts when capture starts. Detection runs locally without live transcription.

To change the default, add this to `~/.config/sensei/config.toml` (or the file
selected by `SENSEI_CONFIG`):

```toml
recording_idle_timeout = "15m" # use "off" to disable
```

For one CLI recording, use `sensei record --idle-timeout 15m` or
`sensei record --idle-timeout off`. A duration limit or manual stop can still
end a recording sooner.

### Recording catalog

Sensei keeps its catalog at **`~/.config/sensei/sensei.db`**. Bundled SQLCipher
encrypts the database at rest, including paths, metadata, and transcripts. Audio
files are stored separately and are not encrypted by Sensei.

The catalog key is stored in macOS Keychain, Windows Credential Manager, or
Linux Secret Service. On headless Linux without Secret Service, set
`SENSEI_CATALOG_KEY` to a securely generated 32-byte key encoded as 64 hex
characters before the first catalog open, and supply the same key on each run.
Keep the original key when backing up or moving the catalog; the database
cannot be recovered without it.

Quit older Sensei instances before upgrading. On the first catalog open, Sensei
automatically copies an existing plaintext catalog into an encrypted database,
checks it, and replaces the original. Older Sensei versions cannot read the
encrypted catalog. Any pre-existing backups or filesystem snapshots can still
contain plaintext.

- New CLI and TUI captures are cataloged after the WAV is saved, including
  recoverable partial recordings. A catalog failure reports the saved audio
  path without deleting the WAV; import the path to retry.
- Opening the workspace or pressing `r` discovers valid WAVs named
  `sensei-YYYY-MM-DD-HHMMSS.wav` (including numeric collision suffixes) directly
  inside the recordings folder. Subdirectories are not scanned.
- Import custom-named or relocated files with `i`. Reimporting the same resolved
  path does not create duplicates. Imports reference the file in place.
- Older default-named files use their filename's local timestamp. Other imports
  use the filesystem creation time, or modification time if unavailable, labeled
  **filesystem estimate**. Imported source and completion status are unknown.
- Missing files remain listed with their metadata and transcripts. Importing a moved file creates
  a separate catalog entry; Sensei does not guess file identity across moves.
- A successful `sensei record --overwrite` replaces the catalog identity and
  clears annotations and transcripts belonging to the old audio. Failed starts leave it intact.

Feature-owned tables use the CLI command name as their prefix:
`record_recordings` stores recording facts and `record_metadata` stores custom
text key/value pairs, unique per recording. `record_transcript_segments` stores
timestamped text by recording. Future features should use their own
command prefix. Schema changes are versioned and applied transactionally.
Schema v2 adds an optional display name; v3 adds transcripts. Schema v4 adds
`config_connections`, `config_connection_settings`, and `config_preferences`
for notes and secrets. Schema v5 adds `notes_entries` and a recording's
`transcript_note_id`, preserving the existing timestamped segments.

New Sensei settings go in this database. A new connection kind reuses the
connection tables. A plain setting uses `config_preferences`. A new shape gets
its own table in the same file on the next schema version. The catalog
encryption key stays in the system credential store. A Notion integration
token is stored with its notes connection in this database. A secrets
connection stores an identifier here; the 1Password credential stays in the
system credential store. Do not add a new JSON or TOML file, and do not add a
new key to `config.toml`. That file still holds `recordings_dir` and the
coding agent.

#### Back up or move the catalog key

```sh
sensei key export sensei-catalog.key
sensei key import sensei-catalog.key
```

Close Sensei before copying `~/.config/sensei/sensei.db` to the destination,
then import the key there. If the destination already has a different key,
back up its key and catalog before replacing either. Use `key import --replace`
to replace the stored key; the import still rejects a key that cannot unlock
the encrypted catalog on disk.

The export is an unencrypted key file. Anyone with the key and catalog can
read the catalog, so keep the file in a private location and transfer it
securely. Export refuses to overwrite an existing file. On headless Linux,
you can use the contents of the export file as `SENSEI_CATALOG_KEY` instead
of importing it into a credential store.

The library and metadata editor are cross-platform. Starting audio capture still
requires macOS 15 or newer; Linux and Windows report an unsupported-platform
error without closing the workspace. Moving audio to Trash currently requires
macOS; removing a missing file's catalog entry works on every platform.

### CLI capture

```sh
sensei record
sensei record --source system
sensei record --source mic
sensei record --duration 5m
sensei record --live-transcription
sensei record --name "Weekly standup"
sensei record --duration 1m30s --output ~/Desktop/session.wav
sensei devices
sensei record --input-device '<ID from devices>'
sensei record --output session.wav --overwrite
```

- Default source: `both`, mixed into a single stereo, 48 kHz, 16-bit PCM WAV.
- Default filename: `sensei-YYYY-MM-DD-HHMMSS.wav`, using your local time,
  in the [recordings folder](#recordings-folder).
- `--name` sets an optional catalog display name without changing the file name.
- `--live-transcription` opts into transcription for this capture. Preview text
  goes to interactive stderr; open the recording in the workspace to view the
  saved transcript.
- Timestamp collisions get a numeric suffix, never overwrite another recording.
- `--output` accepts an absolute or relative `.wav` path. Its parent must exist.
- Ctrl+C or SIGTERM stops capture, drains queued audio, and finalizes the WAV.
- Duration begins after capture starts, not while waiting for permissions.
- Each recording stops after at most six hours to stay below WAV's 4 GiB limit.
  WAV consumes about 11.5 MB per minute.
- In `both` mode, each source has a fixed gain of 0.5 to leave mixing headroom.
  Single-source recordings use full gain. Mono microphones are duplicated into
  stereo; hardware sample rates are converted to 48 kHz with a streaming sinc
  resampler.
- Samples are aligned using native host-clock timestamps, not callback arrival.
  A short look-ahead buffer lets the two sources arrive at different times.
- Device disconnection, stream errors, and processing overload stop recording
  with a nonzero exit code. When possible, already-recorded audio is finalized
  and its path is reported as a partial recording.

Recordings are written to a temporary file in the destination directory and
published when finalized. Existing files are left untouched on a failed start,
even with `--overwrite`. If saving fails, a finalized temporary WAV is preserved
and its location is reported. Forced termination (SIGKILL), a crash, or disk
failure cannot guarantee recovery.

## macOS permissions

The executable embeds its usage descriptions in a Mach-O Info.plist section.
On first recording, macOS may ask for system capture and microphone access.
Allow only the permissions you intend to use.

If access fails, open **System Settings > Privacy & Security**:

- **Screen & System Audio Recording**: allow sensei or the terminal/IDE launching
  it. The exact label varies by macOS release.
- **Microphone**: allow sensei or its launching terminal for `mic` and `both`.

Restart the terminal after granting access, then retry. The ScreenCaptureKit
backend requires system capture permission even for mic-only recording.
It receives tiny screen frames internally but discards them immediately; no
screenshots or video are saved.

Protected/DRM playback may not be capturable. System playback is captured across
applications, not from a selectable output device. `devices` lists microphone
inputs only. Use headphones with `both` to avoid the microphone also picking up
speaker playback; this version does not perform echo cancellation.

## Secrets

`sensei secrets` works with files, folders, and text kept in a password manager,
so other computers with access to the same vault can use them. 1Password is
supported through its own command line tool, which handles signing in:

```sh
brew install --cask 1password-cli
# Then turn on Settings > Developer > Integrate with 1Password CLI in the app.
sensei secrets setup
sensei secrets status
```

```sh
sensei secrets keep ~/.env --name root-env --tag project/api   # on one computer
sensei secrets pull root-env --to ~/.env                       # on another
pbpaste | sensei secrets keep --text --name api-token
sensei secrets pull api-token | pbcopy
```

### Secrets tab

Run `sensei secrets` (or press Tab in the workspace) to browse the vault. Items
load when you first open the tab, so recording never asks for access to it.

| Key | Action |
| --- | --- |
| Enter | Pull: show text, choose a field to show, or save a file or folder |
| c | Copy text while viewing it, exactly as stored |
| o | Open the item in 1Password |
| n | Add a file, folder, or text, then name it and add a description and tags |
| e | Rename the selected item, or [all marked items](#rename-several-items) |
| Space / * | Mark an item / mark everything shown, or remove the marks |
| a | Edit the description and tags |
| u | Replace the content of a managed item |
| d / Delete | Delete, after confirming with `y` |
| / | Filter by words, or by tag with `tag:project/api`; Enter keeps the filter |
| v / s | Group by tag or type / choose the sort order (both are remembered) |
| r | Refresh |
| Esc | Cancel what is running, clear the filter, remove marks, or quit |

To choose a file or folder, type to filter, use ← and → to move between folders,
or paste or drop a path. Dotfiles are shown. Text is hidden as you enter it:
Ctrl+T shows it, Ctrl+J adds a line, and Enter continues.

If a change fails, its dialog comes back with everything you entered. Items are
read again before each change, so one that changed elsewhere is not overwritten.
Adding never replaces an existing item. Leaving while a change is being saved asks
first, because stopping it may or may not undo it.

Movement keys match the Recording tab. The list and details show metadata only;
contents are read when you pull an item and forgotten when you close it. Copied
text stays on the clipboard, but macOS and Windows clipboard history tools are
asked not to keep it.

#### Rename several items

To make names consistent, mark items with Space and press `e`. Your
[coding agent](#coding-agent) suggests names, following any guidance you give,
such as "kebab-case, starting with the project". Guidance is remembered.

Review the suggestions before anything changes: Space checks or unchecks one, `a`
checks all, and Enter renames the checked items. Names that clash are flagged with
`!` and start unchecked. An item renamed elsewhere in the meantime is left alone.

The agent is sent the marked items' names, types, tags, descriptions, file names,
field labels, hosts, and source paths, and the names of your other items. Contents
are never read or sent.

### Commands

| Command | What it does |
| --- | --- |
| `setup [--vault V] [--account A] [--as ID]` | Choose a vault. |
| `status` | Check settings, sign-in, and vault access. Exits nonzero if something is wrong. |
| `list [--tag T]... [--json]` | List stored items. Never reads their contents. |
| `keep PATH --name N [--tag T]... [--description D]` | Store a file, or a folder as a ZIP, replacing what was stored under that name. |
| `keep --text --name N` | Store piped text, or ask for it with a hidden prompt. |
| `pull [NAME] [--tag T]... [--id ID] [--to PATH]` | Retrieve an item. With nothing given, choose from the most recent. |
| `pull NAME --field F`, `pull NAME --as-zip` | Read one field of a login or similar item, or save a folder's ZIP file. |
| `delete NAME`, `delete --id ID` | Delete an item after you type `yes`. 1Password keeps it in Recently Deleted for 30 days. |
| `connection add`, `list`, `default ID`, `remove ID` | Manage several vaults. |

1Password may ask you to approve access the first time, in a window that can open
behind others. Sensei waits for your answer and says so after a moment.

Add `-c ID` to any command to use a connection other than the default.

- **Storing:** `keep` replaces only managed items and stops if the name belongs
  to an unmanaged item. Symlinks, special files, and folders over
  4 GiB or 100,000 entries are refused. Descriptions are passed to `op` as
  command arguments, which other programs on your computer can see, so keep
  secrets out of them. Contents are never passed that way.
- **Retrieving:** text and fields go to stdout exactly as stored, and messages go
  to stderr. Files and folders need a path: `--to`, or the one you are asked for.
  Nothing local is ever overwritten, restored files are private to you, and
  Ctrl+C removes anything partly downloaded.

Sensei lists items tagged for its vault browser. Tag filters match whole
segments, so `--tag project` matches `project/api` but not `projectile`.
Repeated tags must all match. Automatic tags can be used too, such as
`--tag meta/type/folder`.

Connections are saved in the encrypted catalog. It holds account and vault
identifiers, never passwords or tokens. An existing `~/.config/sensei/secrets.json`
is imported the first time Sensei opens secrets, then renamed to
`secrets.json.imported` and left unread.

Set `SENSEI_SECRETS_OP_BIN` if `op` is not on your PATH.

## Notes

`sensei notes` keeps markdown notes in Notion. Sensei does not store the text.
Setup creates a database named `Sensei` under a page you share with an internal
integration, and Sensei lists only the pages in that database. Pages anywhere
else stay hidden. The title is the page's Name property. The body is Notion's
markdown, read and written through Notion's markdown API.

Follow [Notion's instructions](https://developers.notion.com/guides/connections-and-tokens/internal-connections)
to create an internal integration and copy its token, then share one page with
the integration. Setup asks for the token in the terminal: Enter submits it,
Ctrl+T shows it, and Esc cancels. Then:

```sh
sensei notes setup
sensei notes status
pbpaste | sensei notes create --name "Week review"
sensei notes show "Week review"
sensei notes list
```

The token is saved in the encrypted catalog with the connection, even when no
page has been shared yet. Share a page with the integration, then open
`sensei notes` and press Enter on **Choose root page**. The picker lists pages
the integration can access; select one to create the `Sensei` database under it.
You can also run `sensei notes setup` again using the saved token.
`SENSEI_NOTION_TOKEN` supplies it for one run and is not written. The catalog
key stays in the system credential store. The catalog also stores the page,
database, and data source ids. Note text is never stored.

An existing `~/.config/sensei/notes.json` is imported the first time and renamed
to `notes.json.imported`.

### Notes tab

Run `sensei notes` (or press Tab in the workspace) to browse the database. Notes
are loaded when you first open the tab. The list shows titles only. The
markdown is read when you open a note and forgotten when you close it.
The reader and editor highlight Markdown syntax while keeping the markup
visible. Common Notion formatting tags like `<b>` are shown with Markdown
delimiters. Copying a note or using `sensei notes show` gives you the raw
Markdown.

| Key | Action |
| --- | --- |
| Enter | Read the selected note, or open the root page picker if setup is incomplete |
| c | Copy the markdown while reading it |
| n | Create a note |
| e | Edit the selected note |
| Ctrl+S | Save the note you are editing. Enter adds a line |
| o | Open the note in the browser |
| d / Delete | Delete, after confirming with `y`. Notion keeps it in Trash until you empty Trash |
| / | Filter by words in the title |
| r | Refresh |
| Esc | Cancel what is running, clear the filter, or quit |

Leaving while a note is being saved asks first, because stopping may or may not
undo it. If a save fails, the editor comes back with what you entered. A note
that changed in Notion since you opened it is not overwritten.

### Commands

| Command | What it does |
| --- | --- |
| `setup [--parent PAGE] [--as ID]` | Save a token and create the `Sensei` database under a page. For a connection that already has its database, it replaces the token and keeps the notes. |
| `status` | Check settings and access. It exits nonzero if something is wrong. |
| `list [--json]` | List managed notes. Never reads their text. |
| `show NAME`, `show --id ID` | Print a note's markdown. |
| `create --name N` | Create a note from markdown on standard input. |
| `edit NAME [--title T]`, `edit --id ID` | Replace a note's markdown from standard input. |
| `delete NAME`, `delete --id ID` | Move a note to Trash after you type `yes`. |
| `open NAME` | Open a note in the browser. |
| `connection add`, `list`, `default ID`, `remove ID` | Manage several connections. Removing one forgets the token and leaves the Notion database in place. |

Add `-c ID` to any command to use a connection other than the default. Two
notes with the same title need `--id`.

## Coding agent

Sensei can ask a coding agent you already use for suggestions. For now, the
Secrets tab uses it to rename several items at once.

```sh
sensei agent list         # which are installed, and how to install the rest
sensei agent set          # choose from the installed agents
sensei agent set claude   # or set one by name
sensei agent show
sensei agent clear
```

Sensei knows `claude`, `codex`, `gemini`, `droid`, `copilot`, `cursor`, `opencode`,
`goose`, `qwen`, `auggie`, `kimi`, and `vibe`. Any other agent that speaks the
[Agent Client Protocol](https://agentclientprotocol.com) can be set by its full
command line, such as `sensei agent set my-agent --acp`. Names are looked up on
each use, and Node.js is found even if it is only installed by a version manager.

The choice is saved in `~/.config/sensei/config.toml`, leaving your other settings
and comments as they are:

```toml
[agent]
name = "claude"                      # or:
# command = ["my-agent", "--acp"]
```

Sensei gives the agent no file or terminal access, starts it in an empty folder
without Sensei's or 1Password's credentials, and rejects everything it asks
permission for. It is still a program running as you, so use only agents you
trust. If it fails, the message includes the end of its own output; often it only
needs you to sign in by running it once yourself.

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests cover CLI parsing, duration limits, collision and overwrite protection,
PCM layouts, timestamp mixing, and resampling against an analytic waveform.
They also cover catalog persistence and v1 migration, discovery/import, metadata isolation,
display names, delete confirmation, Trash failures and active-file protection,
capture cancellation and failure handling with controlled capture fixtures,
quit/save races, and TUI layouts at multiple sizes. `tests/secrets.rs` runs the
secrets commands against `examples/fakeop.rs`, a simulated 1Password CLI,
`tests/notes.rs` runs the notes commands against a local stand-in for the Notion
API, and `tests/agent.rs` uses `examples/fakeagent.rs`, so no
test touches a real vault, a Notion workspace, or asks a real agent. Live terminal checks can use
a temporary `HOME` to avoid modifying the real catalog or scanning personal
recordings.
Live capture also needs manual permission and hardware checks:

1. Record known playback with `--source system --duration 5s`; listen to the WAV.
2. Record microphone input with `--source mic --duration 5s`.
3. Record both using headphones; confirm both are audible and aligned.
4. Stop with Ctrl+C and check the file opens normally.
5. Deny each permission and verify the error, with no existing file replaced.
6. Unplug a selected microphone during recording and check the partial WAV.
7. Repeat recording twice without `--output`; check distinct files in the recordings folder.

## CI and releases

GitHub Actions runs formatting, Clippy, tests, and a release build on macOS,
Linux, and Windows for pushes to `main` and pull requests. A separate macOS job
builds all five release targets with GoReleaser, without signing or publishing.
On `main` it also saves the compiled dependencies, which releases reuse. Sensei
itself is always compiled fresh. Pull requests cannot write to that cache.

A release waits for CI to pass on the tagged commit and stops if it fails, so it
is quickest to tag once CI is green. After fixing or rerunning CI, rerun the
release from its Actions page.

Release tags (`vMAJOR.MINOR.PATCH`, on commits reachable from `main`) publish:

| Platform | Architectures | Archive |
| --- | --- | --- |
| macOS 15+ | Apple Silicon, Intel | `.tar.gz` |
| Linux | x86-64, ARM64 | `.tar.gz` |
| Windows | x86-64 | `.zip` |

Linux and Windows binaries support secrets, notes, and the recording library, but **cannot record audio**.
macOS binaries are Developer ID signed and notarized using GoReleaser and Quill,
with a microphone entitlement. Releases
include `checksums.txt` and update the `sensei` cask in `kshehadeh/homebrew-tap`.

Before releasing, add these repository secrets in
[sensei's Actions settings](https://github.com/kshehadeh/sensei/settings/secrets/actions):

- `MACOS_SIGN_P12`: base64-encoded Developer ID Application `.p12` certificate.
- `MACOS_SIGN_PASSWORD`: password for that certificate.
- `MACOS_NOTARY_KEY`: base64-encoded App Store Connect `.p8` API key.
- `MACOS_NOTARY_KEY_ID`: API key ID.
- `MACOS_NOTARY_ISSUER_ID`: issuer UUID.
- `HOMEBREW_TAP_DEPLOY_KEY`: SSH private key with write access to the tap.

The release workflow fails if any secret is missing, rather than publishing
unsigned macOS binaries. Do not commit signing keys.

For local release validation on macOS, use Rustup (not just Homebrew Rust),
full Xcode with a macOS 15+ SDK and Swift libraries for both architectures, and:

```sh
brew install go-task goreleaser cmake zig cargo-zigbuild mingw-w64
rustup toolchain install stable --profile minimal --component clippy --component rustfmt
rustup default stable
# Adjust this path if Xcode is installed elsewhere:
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
task check release:check
task release:snapshot
```

GoReleaser installs the Rust target libraries automatically. Apple targets use
Cargo and Apple's Swift toolchain, Linux cross-builds use Zig, and Windows
cross-builds use MinGW. Snapshot artifacts go into the ignored `dist/` directory.
`sensei --version` reports the release tag (or Git version with `task build`).
Command Line Tools alone can build the host architecture, but may omit the
Intel Swift compatibility libraries required for the complete release.

Once changes are committed and pushed, preview or publish from a clean `main`
that matches `origin/main`:

```sh
task release:patch -- --dry-run
task release:patch
# Or: task release:minor / task release:major
```

The first release is `v0.1.0`; later releases increment the requested component.
The non-dry-run commands create and push an annotated tag, triggering the signed
GitHub release. They do not commit or push source changes.

## Platform boundary

The CLI, file handling, decoding, resampling, and mixing are Rust. The macOS
backend uses `screencapturekit` bindings, which build their own Swift bridge to
Apple's framework. Windows and Linux capture backends are not implemented.
Their CLI entry points return an explicit unsupported-platform error.

Image repair, compressed formats, separate tracks, speaker labeling, and background
recording are outside this MVP.
