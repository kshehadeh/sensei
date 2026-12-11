import type { Metadata } from "next";
import { Keys, Prompt, Shell, Shot, Term } from "../components";

export const metadata: Metadata = { title: "Recording" };

const keys: [string, string][] = [
  ["?", "Show every shortcut"],
  ["n", "Choose sources and an optional name, then start"],
  ["s", "Stop and save the WAV"],
  ["t", "Transcribe the selected WAV, or open its transcript"],
  ["c", "Copy the transcript while viewing it"],
  ["e", "Rename the selected recording (display name only)"],
  ["a", "Add or update a metadata key and value"],
  ["i", "Import a WAV by path, without copying it"],
  ["d", "Move the audio to Trash, after you press y"],
  ["r", "Refresh the library"],
  ["↑↓  j k", "Select a recording"],
  ["q", "Quit. While recording, confirm stopping and saving first"],
];

export default function RecordingPage() {
  return (
    <Shell current="recording" title="sensei — recording">
      <h2>recording</h2>
      <p>
        Sensei captures macOS system playback, microphone input, or both into one stereo 48 kHz WAV, and
        can transcribe it on the Mac. No account, cloud service, or virtual audio driver is required.
        Open the workspace with <code>sensei</code>. The Recording tab is selected first.
      </p>
      <Shot
        src="/recording/library.png"
        alt="The Recording tab with Weekly standup selected and its metadata on the right"
        caption="Names live in the catalog, not in the file name. Metadata is on the right."
      />

      <h3>Start a recording</h3>
      <p>
        Press <code>n</code>. Pick a source, optionally name it, and press Enter. Tab moves to the name
        field. <code>1</code>, <code>2</code>, or <code>3</code> starts that source immediately. Press{" "}
        <code>t</code> in the picker to turn on live transcription for this take. Press <code>s</code> to
        stop. Capture keeps running while you browse or switch to Secrets, and the header clock stays
        visible on either tab.
      </p>
      <Shot
        src="/recording/sources.png"
        alt="The new-recording dialog offering system audio plus microphone, system audio, or microphone"
        caption="System audio and the microphone are mixed into one file."
      />
      <Shot
        src="/recording/capture.png"
        alt="A recording in progress, with a red REC clock above the library"
        caption="The banner stays up until you stop. s saves the WAV."
      />

      <h3>Transcription</h3>
      <p>
        Select a saved WAV and press <code>t</code>. Sensei uses Apple&apos;s on-device Speech framework.
        When it finishes, press <code>t</code> again to read the timestamped transcript, and{" "}
        <code>c</code> to copy it. The first request may download an Apple speech model for your system
        language. Transcription needs macOS 26 or later. Saved transcripts stay readable without it.
      </p>
      <Shot
        src="/recording/transcript.png"
        alt="A transcript dialog with timestamped lines from Weekly standup"
        caption="Timestamps stay with the text. c copies the whole transcript."
      />

      <h3>Library</h3>
      <Keys rows={keys} />
      <p>
        Successes show as a toast. Warnings and errors stay until the next action. A failed recording
        leaves a banner in place of the clock; press <code>n</code> to try again or <code>x</code> to
        dismiss it. Below 84 columns the panes stack. Below 60×16 the workspace asks you to resize.
      </p>

      <h3>Where files go</h3>
      <p>
        New recordings are saved in <code>~/.config/sensei/recordings</code>. To use another folder, create{" "}
        <code>~/.config/sensei/config.toml</code>:
      </p>
      <Term
        lines={[{ c: "~/.config/sensei/config.toml" }, { out: 'recordings_dir = "~/Audio Recordings"' }]}
      />
      <p>
        Set <code>SENSEI_CONFIG</code> to point at a different settings file. Press <code>r</code> to pick
        up the change. <code>sensei record --output</code> still overrides the destination for one
        recording.
      </p>

      <h3>Catalog</h3>
      <p>
        The catalog is <code>~/.config/sensei/sensei.db</code>. SQLCipher encrypts it, including paths,
        metadata, and transcripts. The audio files themselves are not encrypted. The key is stored in the
        macOS Keychain, Windows Credential Manager, or Linux Secret Service. On a headless Linux machine
        without Secret Service, set <code>SENSEI_CATALOG_KEY</code> to 64 hex characters before the first
        open, and use the same key every time.
      </p>
      <Term
        lines={[
          "sensei key export sensei-catalog.key",
          "sensei key import sensei-catalog.key",
        ]}
      />
      <p>
        Close Sensei before copying the database. The export is an unencrypted key file. Anyone with the
        key and the catalog can read it. <code>key import --replace</code> replaces a stored key only
        after checking that it unlocks the database on disk.
      </p>

      <h3>From the command line</h3>
      <Term
        lines={[
          "sensei record",
          "sensei record --source system",
          "sensei record --source mic --duration 5m",
          'sensei record --name "Weekly standup" --live-transcription',
          "sensei devices",
          "sensei record --input-device '<ID from devices>' --output ~/Desktop/session.wav",
        ]}
      />
      <ul>
        <li>The default source is both, mixed to one stereo 48 kHz 16-bit WAV.</li>
        <li>
          The default file name is <code>sensei-YYYY-MM-DD-HHMMSS.wav</code>. A timestamp collision gets
          a numeric suffix.
        </li>
        <li>Each recording stops after at most six hours. A minute of audio is about 11.5 MB.</li>
        <li>Ctrl+C stops capture, drains queued audio, and finalizes the WAV.</li>
      </ul>

      <h3>macOS permissions</h3>
      <p>
        The first recording may ask for system audio and microphone access. Allow only what you intend to
        use. If access fails, open <strong>System Settings → Privacy &amp; Security</strong> and allow
        sensei, or the terminal launching it, under Screen &amp; System Audio Recording and Microphone.
        Restart the terminal, then try again. System capture permission is required even for microphone-only
        recording. Protected or DRM playback may not be capturable. Use headphones with both sources so the
        microphone does not also pick up the speakers.
      </p>
      <Prompt command="sensei record" />
    </Shell>
  );
}
