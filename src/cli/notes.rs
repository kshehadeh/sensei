use clap::{ArgGroup, Args, Subcommand};

#[derive(Debug, Args)]
pub struct NotesArgs {
    /// Connection to use instead of the default (see `connection list`)
    #[arg(short, long, global = true, value_name = "ID")]
    pub connection: Option<String>,
    /// Without a command, open the workspace on the Notes tab
    #[command(subcommand)]
    pub command: Option<NotesCommand>,
}

#[derive(Debug, Subcommand)]
pub enum NotesCommand {
    /// Choose the Notes account for this computer
    Setup {
        #[command(flatten)]
        connect: ConnectArgs,
    },
    /// Check settings and access to Notes without changing anything
    Status,
    /// List notes Sensei manages, without reading their text
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a note's markdown
    #[command(group(ArgGroup::new("item").required(true).args(["name", "id"])))]
    Show {
        /// Exact title of the note
        name: Option<String>,
        /// ID of the note, as shown by `list`
        #[arg(long)]
        id: Option<String>,
    },
    /// Create a note from markdown on standard input
    Create {
        /// Title of the note
        #[arg(short, long)]
        name: String,
    },
    /// Replace a note's markdown from standard input
    #[command(group(ArgGroup::new("item").required(true).args(["name", "id"])))]
    Edit {
        /// Exact title of the note
        name: Option<String>,
        /// ID of the note, as shown by `list`
        #[arg(long)]
        id: Option<String>,
        /// Title to set; the current title is kept when omitted
        #[arg(long)]
        title: Option<String>,
    },
    /// Delete a note after confirmation
    #[command(group(ArgGroup::new("item").required(true).args(["name", "id"])))]
    Delete {
        /// Exact title of the note
        name: Option<String>,
        /// ID of the note, as shown by `list`
        #[arg(long)]
        id: Option<String>,
    },
    /// Open a note in the Notes app
    #[command(group(ArgGroup::new("item").required(true).args(["name", "id"])))]
    Open {
        /// Exact title of the note
        name: Option<String>,
        /// ID of the note, as shown by `list`
        #[arg(long)]
        id: Option<String>,
    },
    /// Manage note connections
    Connection {
        #[command(subcommand)]
        command: ConnectionCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConnectionCommand {
    /// Add a connection; the first one becomes the default
    Add(ConnectArgs),
    /// List connections, marking the default with *
    List,
    /// Choose the default connection
    Default { id: String },
    /// Forget a connection; the notes themselves are not changed
    Remove { id: String },
}

#[derive(Debug, Default, Args)]
pub struct ConnectArgs {
    /// Short id for the connection (default: derived from the account name)
    #[arg(long = "as", value_name = "ID")]
    pub id: Option<String>,
    /// Note taker (available: notes)
    #[arg(long)]
    pub provider: Option<String>,
    /// Notes account, such as iCloud or "On My Mac"
    #[arg(long)]
    pub account: Option<String>,
}
