import type { Metadata } from "next";
import { Keys, Prompt, Shell, Term } from "../components";

export const metadata: Metadata = { title: "Notes" };

const commands: [string, string][] = [
  ["sensei notes setup", "Choose a Notes account and use its Sensei folder."],
  ["sensei notes status", "Check settings and access to Notes."],
  ["sensei notes list [--json]", "List managed notes. Never reads their text."],
  ["sensei notes show NAME", "Print a note's markdown."],
  ["sensei notes create --name N", "Create a note from markdown on standard input."],
  ["sensei notes edit NAME", "Replace a note's markdown from standard input."],
  ["sensei notes delete NAME", "Delete a note after you type yes."],
  ["sensei notes open NAME", "Open a note in the Notes app."],
];

const keys: [string, string][] = [
  ["Enter", "Read the selected note"],
  ["c", "Copy the markdown while reading it"],
  ["n", "Create a note"],
  ["e", "Edit the selected note"],
  ["Ctrl+S", "Save the note you are editing. Enter adds a line"],
  ["o", "Open the note in Notes"],
  ["d", "Delete, after confirming with y"],
  ["/", "Filter by words in the title"],
  ["r", "Refresh"],
  ["Esc", "Cancel what is running, clear the filter, or quit"],
];

export default function NotesPage() {
  return (
    <Shell current="notes" title="sensei — notes">
      <h2>notes</h2>
      <p>
        <code>sensei notes</code> keeps markdown notes in the Notes app. Sensei stores no note text. It
        lists only the notes in a folder named <code>Sensei</code>, which it creates in the account you
        choose. Notes anywhere else stay hidden. Run <code>sensei notes</code>, or press Tab in the
        workspace. Notes is contacted only when you open this tab.
      </p>

      <h3>Set up this Mac</h3>
      <ul>
        <li>Open Notes and make sure the account you want, such as iCloud, is on.</li>
        <li>
          Run <code>sensei notes setup</code> and choose the account. The first time, macOS asks you to
          allow your terminal to control Notes.
        </li>
      </ul>
      <Term lines={["sensei notes setup", "sensei notes status"]} />
      <p>
        The permission prompt can open behind other windows. Sensei waits, and says so after a moment. If
        it is refused, allow the terminal under{" "}
        <em>System Settings → Privacy &amp; Security → Automation</em>. The connection is saved in{" "}
        <code>~/.config/sensei/notes.json</code>, readable only by you. It holds the account and folder
        names, never the notes.
      </p>
      <p>
        Notes has no tag field its scripting interface can set, and a markdown heading would be treated as
        a tag. The <code>Sensei</code> folder is the marker. A note you create in that folder from the
        Notes app is listed too. A note anywhere else is not.
      </p>

      <h3>Read and write</h3>
      <p>
        The list shows titles only. Enter reads the markdown, and closing it forgets the text. Create and
        edit in the workspace, or pipe markdown to the command.
      </p>
      <Term
        lines={[
          { c: "from the clipboard" },
          "pbpaste | sensei notes create --name 'Week review'",
          "sensei notes show 'Week review'",
          "sensei notes list",
        ]}
      />
      <Keys rows={keys} />
      <p>
        A note that changed in Notes after you opened it is not overwritten. Two notes with the same title
        need <code>--id</code> from <code>list</code>. A locked note is listed, and its text stays in Notes
        until you unlock it there. Deleted notes stay in Recently Deleted for 30 days.
      </p>

      <h3>Commands</h3>
      <Prompt command="sensei notes --help" />
      <table>
        <tbody>
          {commands.map(([command, about]) => (
            <tr key={command}>
              <td>
                <code>{command}</code>
              </td>
              <td>{about}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p>
        Add <code>-c ID</code> to use a connection other than the default. <code>connection list</code>{" "}
        shows them.
      </p>
    </Shell>
  );
}
