import { Prompt, REPO, Shell, Shot, Term } from "./components";

const BANNER = String.raw`
 ____                      _
/ ___|  ___ _ __  ___  ___(_)
\___ \ / _ \ '_ \/ __|/ _ \ |
 ___) |  __/ | | \__ \  __/ |
|____/ \___|_| |_|___/\___|_|
`;

export default function Home() {
  return (
    <Shell current="home" title="sensei — zsh">
      <pre className="banner" aria-label="sensei">
        {BANNER}
      </pre>
      <p className="tagline">
        Record what you hear on your Mac, keep files and text in a vault your other computers can pull
        from, keep markdown notes in Notion, and share preferences across agent sessions.
      </p>

      <section id="what">
        <h2>what is this</h2>
        <p>
          <code>sensei</code> is a terminal workspace and command-line toolkit.{" "}
          <a href="/recording">Recording</a> captures macOS system playback, the microphone, or both into one
          WAV, and can transcribe it on your Mac. <a href="/secrets">Secrets</a> keeps files, folders, and
          text in 1Password so another computer with the same vault can use them.{" "}
          <a href="/notes">Notes</a> keeps markdown notes in Notion and shows only the ones in its Sensei
          database.
        </p>
        <p>Run <code>sensei</code> with no arguments to open the workspace. Tab switches between these three views. Agents access <a href="/memory">memory</a> over MCP.</p>
      </section>

      <section id="capabilities">
        <h2>capabilities</h2>
        <h3>
          <a href="/recording">recording</a>
        </h3>
        <p>
          A library of WAVs, with names, metadata, and transcripts. Capture runs while you keep browsing.
          macOS 15 or newer.
        </p>
        <Shot
          src="/recording/library.png"
          alt="The Recording tab listing four recordings, with details for Weekly standup"
          caption="The library. Details for the selected recording are on the right."
        />
        <h3>
          <a href="/secrets">secret storage</a>
        </h3>
        <p>
          Browse a 1Password vault, pull a file or a note, and add new items. Nothing is read until you pull
          it. macOS, Linux, and Windows.
        </p>
        <Shot
          src="/secrets/list.png"
          alt="The Secrets tab listing five vault items, with details for api-env"
          caption="Browse tagged vault items. Contents stay in the vault until you pull."
        />
        <h3>
          <a href="/notes">notes</a>
        </h3>
        <p>
          Read and write markdown notes that stay in Notion. Sensei lists only the notes in the database
          it manages. macOS, Linux, and Windows.
        </p>
        <Shot
          src="/notes/list.png"
          alt="The Notes tab with Week review selected in a list of four notes"
          caption="Browse titles in the Sensei database and press Enter to read a note."
        />
        <h3><a href="/memory">agent memory</a></h3>
        <p>
          Save a decision once and let another agent find it by meaning. Connect an MCP client,
          then choose which agents should look up relevant details before asking you again.
        </p>
        <Term lines={["sensei memory setup --dry-run"]} />
      </section>

      <section id="install">
        <h2>install</h2>
        <p>
          Recording needs macOS 15 or newer. Secrets needs the{" "}
          <a href="https://developer.1password.com/docs/cli/get-started/">1Password CLI</a> (<code>op</code>)
          and works on macOS and Linux. Notes needs a Notion integration. Windows builds include secrets,
          notes, and the recording library, and cannot capture audio.
        </p>

        <h3>Homebrew (recommended)</h3>
        <Term
          lines={[
            "brew install --cask kshehadeh/tap/sensei",
            "brew install --cask 1password-cli   # if you don't have op yet",
            "sensei --version",
          ]}
        />
        <p>On macOS the cask installs a binary signed with a Developer ID and notarized by Apple.</p>

        <h3>Download a release</h3>
        <p>
          Every <a href={`${REPO}/releases`}>GitHub release</a> has an archive per platform plus{" "}
          <code>checksums.txt</code>. On an Apple Silicon Mac, for the current release:
        </p>
        <Term
          lines={[
            "version=0.4.0",
            'curl -LO "https://github.com/kshehadeh/sensei/releases/download/v$version/sensei_${version}_darwin_arm64.tar.gz"',
            'curl -LO "https://github.com/kshehadeh/sensei/releases/download/v$version/checksums.txt"',
            "shasum -a 256 -c --ignore-missing checksums.txt",
            'tar xzf "sensei_${version}_darwin_arm64.tar.gz" sensei',
            "install -m 0755 sensei ~/.local/bin/sensei",
          ]}
        />
        <p>
          Use <code>darwin_amd64</code>, <code>linux_amd64</code>, <code>linux_arm64</code>, or{" "}
          <code>windows_amd64</code> (a <code>.zip</code>) for other platforms. Replace <code>0.4.0</code>{" "}
          with the tag you want.
        </p>

        <h3>From source</h3>
        <Term
          lines={[
            { c: "requires Rust 1.87+, CMake, and Xcode Command Line Tools" },
            "git clone https://github.com/kshehadeh/sensei.git && cd sensei",
            "cargo install --path . --locked",
          ]}
        />

        <h3>Staying current</h3>
        <Term
          lines={[
            "sensei update           # install the latest stable release",
            "sensei update --check   # only report whether a newer release exists",
          ]}
        />
        <p>
          Homebrew installs upgrade with Homebrew. Cargo installs rebuild the published tag. A downloaded
          binary is replaced in place after its checksum is verified.
        </p>
      </section>

      <section id="contribute">
        <h2>contribute</h2>
        <p>
          Issues and pull requests are welcome at <a href={REPO}>github.com/kshehadeh/sensei</a>.
        </p>
        <Term
          lines={[
            "cargo fmt --check",
            "cargo clippy --locked --all-targets -- -D warnings",
            "cargo test --locked",
          ]}
        />
        <ul>
          <li>
            Secret-storage tests run against a simulated 1Password CLI (<code>examples/fakeop.rs</code>).
            They never touch a real vault.
          </li>
          <li>
            Agent tests use <code>examples/fakeagent.rs</code>, so nothing asks a real coding agent.
          </li>
        </ul>
        <p>
          <a href={`${REPO}/issues`}>issues</a> · <a href={`${REPO}/pulls`}>pull requests</a> ·{" "}
          <a href={`${REPO}/releases`}>releases</a>
        </p>
      </section>

      <Prompt command="sensei" />
    </Shell>
  );
}
