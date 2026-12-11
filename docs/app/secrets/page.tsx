import type { Metadata } from "next";
import { Keys, Prompt, REPO, Shell, Shot, Term } from "../components";

export const metadata: Metadata = { title: "Secrets" };

const commands: [string, string][] = [
  ["sensei secrets setup", "Choose a vault. Offers to import existing store settings."],
  ["sensei secrets status", "Check settings, sign-in, and vault access."],
  ["sensei secrets list [--tag T]", "List items. Never reads their contents."],
  ["sensei secrets keep PATH --name N", "Store a file, or a folder as a ZIP."],
  ["sensei secrets keep --text --name N", "Store piped text, or ask with a hidden prompt."],
  ["sensei secrets pull NAME [--to PATH]", "Retrieve an item. Text goes to stdout."],
  ["sensei secrets delete NAME", "Delete an item after you type yes."],
  ["sensei secrets connection …", "Add, list, choose, or remove a vault connection."],
];

const keys: [string, string][] = [
  ["Enter", "Pull: show text, choose a field, or save a file or folder"],
  ["c", "Copy text while viewing it, exactly as stored"],
  ["n", "Add a file, folder, or text"],
  ["e", "Rename the selected item, or all marked items"],
  ["Space", "Mark an item. * marks everything shown"],
  ["a", "Edit the description and tags"],
  ["u", "Replace the content of an item Sensei or store added"],
  ["d", "Delete, after confirming with y"],
  ["/", "Filter by words, or by tag with tag:project/api"],
  ["o", "Open the item in 1Password"],
  ["v  s", "Group by tag or type, or choose the sort order"],
  ["r", "Refresh"],
  ["Esc", "Cancel what is running, clear the filter, remove marks, or quit"],
];

export default function SecretsPage() {
  return (
    <Shell current="secrets" title="sensei — secrets">
      <h2>secret storage</h2>
      <p>
        <code>sensei secrets</code> keeps files, folders, and text in 1Password so other computers with the
        same vault can use them. It is a port of <a href="https://github.com/kshehadeh/store">store</a>.
        Both tools use the same items, so they can be used side by side. Run <code>sensei secrets</code>,
        or press Tab in the workspace. The vault is contacted only when you open this tab.
      </p>

      <h3>Set up each computer</h3>
      <ul>
        <li>
          Install the <a href="https://developer.1password.com/docs/cli/get-started/">1Password CLI</a> and
          turn on <em>Settings → Developer → Integrate with 1Password CLI</em> in the app.
        </li>
        <li>
          Run <code>sensei secrets setup</code> and choose the account and vault.{" "}
          <strong>Pick the same vault on every computer.</strong>
        </li>
        <li>
          <code>sensei secrets setup --from-store</code> copies connections and preferences from store
          without asking.
        </li>
      </ul>
      <Term
        lines={[
          "brew install --cask 1password-cli",
          "sensei secrets setup",
          "sensei secrets status",
        ]}
      />
      <p>
        1Password may ask you to approve access the first time, in a window that can open behind others.
        Sensei waits, and says so after a moment. Connections are saved in the encrypted catalog. It holds
        account and vault identifiers, never passwords or tokens. An existing <code>secrets.json</code> is
        imported once and renamed to <code>secrets.json.imported</code>.
      </p>

      <h3>The vault browser</h3>
      <p>
        The list shows metadata only. Contents are read when you pull an item and forgotten when you close
        it. Any item tagged under <code>store/</code> appears, whoever created it.
      </p>
      <Shot
        src="/secrets/list.png"
        alt="The Secrets tab listing api-env, github-token, dotfiles, ssh-config, and openai-key"
        caption="Type, tags, host, and source path. The secret itself is not on screen."
      />

      <h3>Filter</h3>
      <p>
        Press <code>/</code> and type. <code>tag:project/api</code> matches that tag and its children, so{" "}
        <code>project</code> matches <code>project/api</code> but not <code>projectile</code>. Enter keeps
        the filter. Esc clears it.
      </p>
      <Shot
        src="/secrets/filter.png"
        alt="The Secrets list filtered to items matching api"
        caption="api keeps api-env and github-token."
      />

      <h3>Pull</h3>
      <p>
        Enter pulls the selection. Text opens in the workspace. Press <code>c</code> there to copy it.
        Files and folders ask where to save. Nothing local is overwritten, and Ctrl+C removes a partial
        download.
      </p>
      <Shot
        src="/secrets/pull.png"
        alt="A dialog showing the text of github-token"
        caption="Pulled text stays in the workspace. c copies it."
      />
      <Term
        lines={[
          "sensei secrets keep ~/.env --name root-env --tag project/api",
          "sensei secrets pull root-env --to ~/.env",
          "pbpaste | sensei secrets keep --text --name api-token",
          "sensei secrets pull api-token | pbcopy",
        ]}
      />

      <h3>Add</h3>
      <p>
        Press <code>n</code> to add a file, a folder, or text. Then name it and add a description and tags.
        Adding never replaces an existing item. Folders are stored as a ZIP. Symlinks, special files, and
        folders over 4 GiB or 100,000 entries are refused.
      </p>
      <Shot
        src="/secrets/add.png"
        alt="The add dialog offering File, Folder, or Text"
        caption="n: choose what to store. Text is hidden as you type."
      />

      <h3>Rename several items</h3>
      <p>
        Mark items with Space and press <code>e</code>. Sensei asks the{" "}
        <a href="#agent">coding agent</a> you already use for consistent names, following any guidance you
        give, such as &ldquo;kebab-case, starting with the project&rdquo;. Guidance is remembered.
      </p>
      <p>
        Review the suggestions before anything changes. Space checks or unchecks one, <code>a</code> checks
        all, and Enter renames the checked items. A name that clashes is flagged with <code>!</code> and
        starts unchecked. An item renamed elsewhere in the meantime is left alone.
      </p>
      <Shot
        src="/secrets/rename.png"
        alt="A review dialog listing old names, suggested names, and one clash left unchecked"
        caption="Nothing is renamed until you press Enter. The clashing name starts unchecked."
      />

      <h3 id="agent">Coding agent</h3>
      <p>
        The agent is used here, to rename several items at once. It is sent names, types, tags,
        descriptions, file names, field labels, hosts, and source paths, plus the names of your other
        items. Contents are never read or sent.
      </p>
      <Term
        lines={[
          "sensei agent list         # which are installed, and how to install the rest",
          "sensei agent set          # choose from the installed agents",
          "sensei agent set claude",
          "sensei agent show",
          "sensei agent clear",
        ]}
      />
      <p>
        Sensei knows <code>claude</code>, <code>codex</code>, <code>gemini</code>, <code>droid</code>,{" "}
        <code>copilot</code>, <code>cursor</code>, <code>opencode</code>, <code>goose</code>,{" "}
        <code>qwen</code>, <code>auggie</code>, <code>kimi</code>, and <code>vibe</code>. Any other agent
        that speaks the <a href="https://agentclientprotocol.com">Agent Client Protocol</a> can be set by
        its command line, such as <code>sensei agent set my-agent --acp</code>.
      </p>
      <p>
        The choice is saved in <code>~/.config/sensei/config.toml</code>. Sensei gives the agent no file or
        terminal access, starts it in an empty folder, and rejects every permission it asks for. It is
        still a program running as you, so use only agents you trust.
      </p>

      <h3>Commands</h3>
      <table>
        <thead>
          <tr>
            <th>command</th>
            <th>what it does</th>
          </tr>
        </thead>
        <tbody>
          {commands.map(([cmd, desc]) => (
            <tr key={cmd}>
              <td>
                <code>{cmd}</code>
              </td>
              <td>{desc}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p>
        Add <code>-c ID</code> to use a connection other than the default.{" "}
        <code>--tag project/api</code> means <code>store/project/api</code>. Text and fields go to stdout
        exactly as stored. Set <code>SENSEI_SECRETS_OP_BIN</code> if <code>op</code> is not on your PATH.
      </p>
      <ul>
        <li>
          <code>keep</code> replaces only items that Sensei or store created, and stops if the name belongs
          to anything else.
        </li>
        <li>
          Descriptions are passed to <code>op</code> as command arguments, which other programs on your
          computer can see. Keep secrets out of them.
        </li>
        <li>1Password keeps a deleted item in Recently Deleted for 30 days.</li>
      </ul>

      <h3>Keys</h3>
      <Keys rows={keys} />
      <p>
        The full reference is in the <a href={`${REPO}#secrets`}>README</a>.
      </p>
      <Prompt command="sensei secrets pull" />
    </Shell>
  );
}
