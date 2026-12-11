use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// List known agents, which are installed, and how to install the rest
    List,
    /// Choose the agent by name, or by the command line of any ACP agent
    ///
    /// With nothing given, choose from the installed agents. A known name is
    /// looked up each time it is used, so upgrades are picked up.
    #[command(
        after_help = "Examples:\n  sensei agent set claude\n  sensei agent set my-agent --acp"
    )]
    Set {
        /// A name from `sensei agent list`, or a command and its arguments
        #[arg(
            value_name = "NAME | COMMAND",
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        agent: Vec<String>,
    },
    /// Show the chosen agent and how Sensei starts it
    Show,
    /// Stop using an agent
    Clear,
}
