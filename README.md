# sensei

A Rust CLI for local media work. The first version records macOS system playback,
microphone input, or both into one WAV file. No account, cloud service, or virtual
audio driver is required.

## Requirements

- macOS 15 or newer, with a logged-in desktop and an available display.
- Rust 1.87 or newer, Xcode Command Line Tools, and CMake to build.
- System capture permission, plus microphone permission when recording input.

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

## Recording

```sh
sensei record
sensei record --source system
sensei record --source mic
sensei record --duration 5m
sensei record --duration 1m30s --output ~/Desktop/session.wav
sensei devices
sensei record --input-device '<ID from devices>'
sensei record --output session.wav --overwrite
```

- Default source: `both`, mixed into a single stereo, 48 kHz, 16-bit PCM WAV.
- Default destination: `~/Downloads/sensei-YYYY-MM-DD-HHMMSS.wav`, using your local
  time. The Downloads directory is created if necessary.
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

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests cover CLI parsing, duration limits, collision and overwrite protection,
PCM layouts, timestamp mixing, and resampling against an analytic waveform.
Live capture also needs manual permission and hardware checks:

1. Record known playback with `--source system --duration 5s`; listen to the WAV.
2. Record microphone input with `--source mic --duration 5s`.
3. Record both using headphones; confirm both are audible and aligned.
4. Stop with Ctrl+C and check the file opens normally.
5. Deny each permission and verify the error, with no existing file replaced.
6. Unplug a selected microphone during recording and check the partial WAV.
7. Repeat recording twice without `--output`; check distinct files in Downloads.

## CI and releases

GitHub Actions runs formatting, Clippy, tests, and a release build on macOS,
Linux, and Windows for pushes to `main` and pull requests. A separate macOS job
builds all five release targets with GoReleaser, without signing or publishing.

Release tags (`vMAJOR.MINOR.PATCH`, on commits reachable from `main`) publish:

| Platform | Architectures | Archive |
| --- | --- | --- |
| macOS 15+ | Apple Silicon, Intel | `.tar.gz` |
| Linux | x86-64, ARM64 | `.tar.gz` |
| Windows | x86-64 | `.zip` |

Linux and Windows binaries build the CLI but **cannot record audio yet**.
macOS binaries are Developer ID signed and notarized using the same
GoReleaser/Quill approach as store, with a microphone entitlement. Releases
include `checksums.txt` and update the `sensei` cask in `kshehadeh/homebrew-tap`.
The private repository's release assets require GitHub access.

Before releasing, add these repository secrets in
[sensei's Actions settings](https://github.com/kshehadeh/sensei/settings/secrets/actions),
using the same credential sources as store:

- `MACOS_SIGN_P12`: base64-encoded Developer ID Application `.p12` certificate.
- `MACOS_SIGN_PASSWORD`: password for that certificate.
- `MACOS_NOTARY_KEY`: base64-encoded App Store Connect `.p8` API key.
- `MACOS_NOTARY_KEY_ID`: API key ID.
- `MACOS_NOTARY_ISSUER_ID`: issuer UUID.
- `HOMEBREW_TAP_DEPLOY_KEY`: SSH private key with write access to the tap.

The release workflow fails if any secret is missing, rather than publishing
unsigned macOS binaries. Secrets from store are not automatically shared with
sensei. Do not commit signing keys.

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

Image repair, compressed formats, separate tracks, transcription, and background
recording are outside this MVP.
