mod linux;
mod operations;

use clap::{Parser, Subcommand};
#[derive(Parser)]
#[command(name = "cage", version)]
struct Cli {
    /// Root directory for storage of container state
    #[arg(long, default_value = "/tmp/cage")]
    root: String,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    // Create: https://github.com/opencontainers/runtime-spec/blob/main/runtime.md#create
    Create {
        /// Container id
        id: String,
        /// Path to the bundle directory
        #[arg(short, long)]
        bundle: String,
    },
    // Start: https://github.com/opencontainers/runtime-spec/blob/main/runtime.md#start
    Start {
        id: String,
    },
    // State: https://github.com/opencontainers/runtime-spec/blob/main/runtime.md#state
    State {
        id: String,
    },
    // Delete: https://github.com/opencontainers/runtime-spec/blob/main/runtime.md#delete
    Delete {
        id: String,
        /// Forcibly delete the container, killing it if it is still running.
        // This flag is not declared in the OCI runtime spec but it is implemented for most of the providers.
        // runtime-tools relies on it when cleaning up after a validation run.
        #[arg(short, long)]
        force: bool,
    },
    // Kill: https://github.com/opencontainers/runtime-spec/blob/main/runtime.md#kill
    Kill {
        id: String,
        signal: String,
    },
}

fn main() -> Result<(), String> {
    let cli = Cli::parse();
    let root = cli.root.clone();

    let res = match cli.command {
        Commands::Create { id, bundle } => operations::create::create(&id, &bundle, &root),
        Commands::Start { id } => operations::start::start(&id, &root),
        Commands::State { id } => operations::state::state(&id, &root),
        Commands::Delete { id, force } => operations::delete::delete(&id, &root, &force),
        Commands::Kill { id, signal } => operations::kill::kill(&id, &signal, &root),
    };

    // TODO: avoid fatal errors in commands
    if let Err(e) = res {
        eprintln!("cage: {e}");
        std::process::exit(1);
    }

    Ok(())
}
