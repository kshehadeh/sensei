use clap::{ArgGroup, Args, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct SecretsArgs {
    /// Connection to use instead of the default (see `connection list`)
    #[arg(short, long, global = true, value_name = "ID")]
    pub connection: Option<String>,
    /// Without a command, open the workspace on the Secrets tab
    #[command(subcommand)]
    pub command: Option<SecretsCommand>,
}

#[derive(Debug, Subcommand)]
pub enum SecretsCommand {
    /// Choose a vault for this computer, or import settings from store
    Setup {
        #[command(flatten)]
        connect: ConnectArgs,
        /// Copy connections and preferences from the store command line tool
        #[arg(long, conflicts_with_all = ["id", "provider", "account", "vault"])]
        from_store: bool,
    },
    /// Check settings, sign-in, and vault access without changing anything
    Status,
    /// Store a file, folder, or text, or replace what was stored under its name
    ///
    /// Text is read from standard input, or from a hidden prompt in a terminal.
    /// Items that Sensei or store did not create are never replaced.
    Keep(KeepArgs),
    /// Retrieve an item by name, tags, or ID, or choose a recent one
    ///
    /// Text and fields are written to standard output exactly as stored. Files
    /// and folders are saved to a new path; nothing local is ever overwritten.
    Pull(PullArgs),
    /// Delete a stored item after confirmation
    #[command(group(ArgGroup::new("item").required(true).args(["name", "id"])))]
    Delete {
        /// Exact name of the item
        name: Option<String>,
        /// ID of the item, as shown by `list`
        #[arg(long)]
        id: Option<String>,
    },
    /// List stored items without reading their contents
    List {
        /// Only items with this tag, such as project/api; repeat to require several
        #[arg(short, long = "tag", value_name = "TAG", value_delimiter = ',')]
        tags: Vec<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage vault connections
    Connection {
        #[command(subcommand)]
        command: ConnectionCommand,
    },
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("content").required(true).args(["path", "text"])))]
pub struct KeepArgs {
    /// File or folder to store
    pub path: Option<PathBuf>,
    /// Store text instead of a path
    #[arg(long)]
    pub text: bool,
    /// Name of the item in the vault
    #[arg(short, long)]
    pub name: String,
    /// Label to add, such as project/api; repeat to add several
    #[arg(short, long = "tag", value_name = "TAG", value_delimiter = ',')]
    pub tags: Vec<String>,
    /// Description to save with the item; do not include anything secret
    #[arg(long)]
    pub description: Option<String>,
}

#[derive(Debug, Args)]
pub struct PullArgs {
    /// Exact name of the item
    pub name: Option<String>,
    /// Only items with this tag; repeat to require several
    #[arg(short, long = "tag", value_name = "TAG", value_delimiter = ',')]
    pub tags: Vec<String>,
    /// ID of the item, as shown by `list`
    #[arg(long)]
    pub id: Option<String>,
    /// Where to save; an existing folder receives the item inside it
    #[arg(long, value_name = "PATH")]
    pub to: Option<PathBuf>,
    /// Save a folder as a ZIP file instead of extracting it
    #[arg(long)]
    pub as_zip: bool,
    /// Field to read from an item such as a login: label, Section.label, or ID
    #[arg(long)]
    pub field: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum ConnectionCommand {
    /// Add a connection; the first one becomes the default
    Add(ConnectArgs),
    /// List connections, marking the default with *
    List,
    /// Choose the default connection
    Default { id: String },
    /// Forget a connection; the vault itself is not changed
    Remove { id: String },
}

#[derive(Debug, Default, Args)]
pub struct ConnectArgs {
    /// Short id for the connection (default: derived from the vault name)
    #[arg(long = "as", value_name = "ID")]
    pub id: Option<String>,
    /// Vault provider (available: 1password)
    #[arg(long)]
    pub provider: Option<String>,
    /// Account to use: a sign-in address, email, or account ID
    #[arg(long)]
    pub account: Option<String>,
    /// Vault name or ID
    #[arg(long)]
    pub vault: Option<String>,
}

impl ConnectArgs {
    pub fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.provider.is_none()
            && self.account.is_none()
            && self.vault.is_none()
    }
}
