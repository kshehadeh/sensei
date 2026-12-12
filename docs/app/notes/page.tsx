import type { Metadata } from "next";
import { Keys, Prompt, Shell, Shot, Term } from "../components";

export const metadata: Metadata = { title: "Notes" };

const commands: [string, string][] = [
  ["sensei notes setup", "Save a Notion token and create the Sensei database."],
  ["sensei notes status", "Check the connection and the database."],
  ["sensei notes list [--json]", "List managed notes. Never reads their text."],
  ["sensei notes show NAME", "Print a note's markdown."],
  ["sensei notes create --name N", "Create a note from markdown on standard input."],
  ["sensei notes edit NAME", "Replace a note's markdown from standard input."],
  ["sensei notes delete NAME", "Move a note to Trash after you type yes."],
  ["sensei notes open NAME", "Open a note in the browser."],
];

const keys: [string, string][] = [
  ["Enter", "Read the selected note"],
  ["c", "Copy the markdown while reading it"],
  ["n", "Create a note"],
  ["e", "Edit the selected note"],
  ["Ctrl+S", "Save the note you are editing. Enter adds a line"],
  ["o", "Open the note in the browser"],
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
        <code>sensei notes</code> keeps markdown notes in Notion. Sensei stores no note text. Setup creates
        a database named <code>Sensei</code> under a page you share with an internal integration, and Sensei
        lists only the pages in that database. Pages anywhere else stay hidden. Run <code>sensei notes</code>,
        or press Tab in the workspace. Notion is contacted only when you open this tab.
      </p>
      <Shot
        src="/notes/list.png"
        alt="The Notes tab listing four notes, with dates and the Notion database shown for Week review"
        caption="The list shows titles from the Sensei database. The selected note’s details are on the right."
      />

      <h3>Connect Notion</h3>
      <ul>
        <li>
          Create an internal integration by following{" "}
          <a href="https://developers.notion.com/guides/connections-and-tokens/internal-connections">
            Notion&apos;s instructions
          </a>{" "}
          and copy its token.
        </li>
        <li>
          Share one Notion page with that integration. The token is saved even if you have not
          shared a page yet; share one, then run <code>sensei notes setup</code> again.
        </li>
        <li>
          Run <code>sensei notes setup</code>. It asks for the token in the terminal: Enter submits it,
          Ctrl+T shows it, and Esc cancels. Pass <code>--parent PAGE</code> to choose the page, or let
          setup list the pages the integration can see.
        </li>
      </ul>
      <Term lines={["sensei notes setup", "sensei notes status"]} />
      <p>
        The token is saved in the encrypted catalog at{" "}
        <code>~/.config/sensei/sensei.db</code>, with the connection. Note text is never stored
        there. The catalog key stays in the system credential store. An existing{" "}
        <code>notes.json</code> is imported once and renamed to <code>notes.json.imported</code>.
      </p>
      <p>
        The <code>Sensei</code> database is the marker. A page you create in that database from Notion is
        listed too. A page anywhere else is not. The title is the Name property, and the body is Notion
        markdown.
      </p>

      <h3>Read and write</h3>
      <p>
        The list shows titles only. Enter reads the markdown, and closing it forgets the text. Create and
        edit in the workspace, or pipe markdown to the command.
      </p>
      <Shot
        src="/notes/read.png"
        alt="The Week review note open in a reader showing its Markdown headings and bullet lists"
        caption="Press Enter to read a note, c to copy its markdown, or e to edit it."
      />
      <Shot
        src="/notes/edit.png"
        alt="The Notes editor with a title field and a multiline Markdown field for Week review"
        caption="Press Tab to switch between the title and markdown fields, and Ctrl+S to save."
      />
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
        A note that changed in Notion after you opened it is not overwritten. Two notes with the same title
        need <code>--id</code> from <code>list</code>. Deleting moves the page to Trash. Notion keeps it
        there until you empty Trash. Removing a connection forgets the token and leaves the database in
        place.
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
