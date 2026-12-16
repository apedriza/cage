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

    match cli.command {
        Commands::Create { id, bundle } => {
            if let Err(e) = operations::create::create(&id, &bundle, &root) {
                eprintln!("cage: {e}");
                std::process::exit(1);
            }
        }
        Commands::Start { id } => {
            operations::start::start(&id, &root);
        }
        Commands::State { id } => {
            operations::state::state(&id, &root);
        }
        Commands::Delete { id } => {
            if let Err(e) = operations::delete::delete(&id, &root) {
                eprintln!("cage: {e}");
                std::process::exit(1);
            }
        }
        Commands::Kill { id, signal } => {
            if let Err(e) = operations::kill::kill(&id, &signal, &root) {
                eprintln!("cage: {e}");
                std::process::exit(1);
            }
        }
    }

    Ok(())
}
