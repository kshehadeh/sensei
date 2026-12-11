use clap::{Args, Subcommand};

#[derive(Debug, Args)]
pub struct SecretsArgs {
    /// Connection to use instead of the default (see `connection list`)
    #[arg(short, long, global = true, value_name = "ID")]
    pub connection: Option<String>,
    #[command(subcommand)]
    pub command: SecretsCommand,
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
