import type { Metadata } from "next";
import { Keys, Shell, Term } from "../components";

export const metadata: Metadata = {
  title: "Agent memory",
  description: "Connect agents to Sensei over MCP, choose which agents get recall instructions, and test memory across sessions.",
};

const agents = [
  ["claude", "~/.claude/CLAUDE.md"],
  ["codex", "~/.codex/AGENTS.md"],
  ["gemini", "~/.gemini/GEMINI.md"],
  ["droid", "~/.factory/AGENTS.md"],
  ["copilot", "~/.copilot/copilot-instructions.md"],
  ["opencode", "~/.config/opencode/AGENTS.md"],
];

export default function MemoryPage() {
  return (
    <Shell current="memory" title="sensei — agent memory">
      <h2>agent memory</h2>
      <p>
        Tell one agent how you like to work and let another find that preference in a later
        session. Sensei stores memories in your encrypted local catalog and searches by meaning.
        Agents can use different wording to find the same decision.
      </p>

      <h3>1. connect each agent</h3>
      <p>
        Add a local stdio server to each agent’s Model Context Protocol (MCP) settings.
        Set the command to <code>sensei</code> and pass <code>mcp</code> as its only argument.
        For clients that use <code>mcpServers</code>, merge this entry into the existing configuration.
      </p>
      <pre className="term">{JSON.stringify({
        mcpServers: { "sensei-memory": { command: "sensei", args: ["mcp"] } },
      }, null, 2)}</pre>
      <p>
        Restart the client and check that it lists <code>memory_search</code>. If it cannot
        find Sensei, use the full path to the executable. The setup command below edits
        agent instructions only. Each client needs its own MCP connection.
      </p>

      <h3>2. choose who should look things up</h3>
      <p>
        Preview the instructions, then run setup again to apply them. Each run opens a fresh
        picker of supported agents on your <code>PATH</code>. Check the file beside each name.
        Only checked files change. Unchecking an agent leaves any existing instructions in place.
      </p>
      <Term lines={["sensei memory setup --dry-run", "sensei memory setup"]} />
      <Keys rows={[
        ["↑ ↓", "Move between agents."],
        ["Space", "Check or uncheck the current agent. Clicking a row also toggles it."],
        ["Type", "Filter the list. Hidden selections stay checked."],
        ["Ctrl+U", "Clear the filter to review all selections."],
        ["Enter", "Confirm one or more checked agents."],
        ["Esc", "Cancel without changing files."],
      ]} />
      <p>
        Start a new session. The guidance asks the agent to look up relevant preferences and
        past decisions before asking you to repeat yourself. The agent decides when to search.
      </p>

      <h3>3. try it across sessions</h3>
      <p>Ask your agent to save a global preference.</p>
      <blockquote>Remember in Sensei that I prefer a one-sentence summary at the top of a pull request.</blockquote>
      <p>
        Start a fresh session and ask “How do I like PR descriptions to begin?” Check the
        tool activity for <code>memory_search</code>. If the agent skips the lookup, ask it
        to search Sensei directly. The first search or save downloads the embedding model
        from Hugging Face, so it needs an internet connection.
      </p>
      <p>
        For project decisions, give the agent a project name and reuse it when searching.
        A search with a project scope includes global memories and that project’s memories.
        Omitting the scope searches only global memories. Results are ranked by similarity.
        Even the closest match can be unrelated.
      </p>

      <h3>configure specific agents</h3>
      <p>
        For scripts or agents missing from the picker, name the agents directly or specify
        one Markdown file. Both options bypass detection.
      </p>
      <Term lines={[
        "sensei memory setup --agent codex,claude",
        "sensei memory setup --file ./AGENTS.md --dry-run",
      ]} />
      <table>
        <thead><tr><th>agent</th><th>default instructions file</th></tr></thead>
        <tbody>
          {agents.map(([name, path]) => (
            <tr key={name}><td><code>{name}</code></td><td><code>{path}</code></td></tr>
          ))}
        </tbody>
      </table>

      <h3>control what gets saved</h3>
      <p>
        By default, the installed instructions ask agents to wait for an explicit request
        before saving, changing, or deleting memories. To let an agent save durable preferences
        and decisions you explicitly state, enable auto-save for that agent.
      </p>
      <Term lines={[
        { c: "Allow Codex to save stated preferences and decisions" },
        "sensei memory setup --agent codex --auto-save",
        { c: "Restore explicit requests only" },
        "sensei memory setup --agent codex",
      ]} />
      <p>
        Setup replaces the section between <code>&lt;!-- sensei-memory:start --&gt;</code> and{" "}
        <code>&lt;!-- sensei-memory:end --&gt;</code>. Delete that section including both markers to remove the
        guidance. This leaves saved memories and the MCP connection intact.
      </p>
      <p>
        These instructions guide agent behavior. Any connected client with tool access can
        read and change memories. Project scopes filter searches and provide no access control.
        Sensei computes embeddings locally, but matching text goes to the requesting client
        and may reach its model provider. Keep credentials out of memories.
      </p>
    </Shell>
  );
}
