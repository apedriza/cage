use std::path::Path;

use clap::{Parser, Subcommand};
use nix::sched::{CloneFlags, unshare};
use nix::{
    mount::{MsFlags, mount},
    sys::wait::waitpid,
    unistd::{ForkResult, chdir, chroot, execvp, fork, getgid, getuid, sethostname},
};
use oci_spec::runtime::{LinuxNamespaceType, Spec};

#[derive(Parser)]
#[command(name = "cage", version)]
struct Cli {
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
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Create { id, bundle } => {
            create(&id, &bundle);
        }
        Commands::Start { id } => {
            // TODO
        }
        Commands::State { id } => {
            // TODO
        }
        Commands::Delete { id } => {
            // TODO
        }
    }
}

fn create(id: &str, bundle: &str) {
    let oci_spec =
        Spec::load(format!("{}/config.json", bundle)).expect("error loading config.json");

    let mut flags = CloneFlags::empty();
    let namespaces = oci_spec
        .linux()
        .as_ref()
        .unwrap()
        .namespaces()
        .as_ref()
        .unwrap();
    for ns in namespaces {
        match ns.typ() {
            LinuxNamespaceType::Uts => flags |= CloneFlags::CLONE_NEWUTS,
            LinuxNamespaceType::Pid => flags |= CloneFlags::CLONE_NEWPID,
            LinuxNamespaceType::Mount => flags |= CloneFlags::CLONE_NEWNS,
            LinuxNamespaceType::Network => flags |= CloneFlags::CLONE_NEWNET,
            LinuxNamespaceType::User => flags |= CloneFlags::CLONE_NEWUSER,
            LinuxNamespaceType::Ipc => flags |= CloneFlags::CLONE_NEWIPC,
            LinuxNamespaceType::Cgroup => flags |= CloneFlags::CLONE_NEWCGROUP,
            LinuxNamespaceType::Time => {
                eprintln!("warning: time namespace not supported, ignoring")
            }
        }
    }

    let user_id = getuid();
    let group_id = getgid();

    // unshare will create new namespaces and set those namespaces for the current process, with the exception
    // of PID namespace. For the PID namespace, the 'pid_for_children' is set to the new PID namespace and not
    // the curret namespace used by the process as it is not allowed to change the PID namespace of a running
    // process. For the rest of the namespaces, the change is made in-flight for the current process, using a
    // the new namespaces which are a copy of the current namespaces (UTS, MOUNT)
    // Panic in case of errors during namespace's creation.
    unshare(flags).expect("error creating namespaces");
    // Note: a network namespace will create a namespace with only 'lo' interface. In order to communicate the
    // namespace with outside, we need to create a veth pair and configure the expected ips and routes for it.

    // Now that new user namespace copy is being used, the process executing the "create" command in the new user
    // namespace needs to have a map to the user out of the container.

    // Setting setgroups to 'deny' disables the setgroups() syscall in this namespace. The kernel requires this
    // before allowing gid_map to be written. Being able to both map groups and drop them would let a process
    // bypass group-based deny permissions on the host.
    std::fs::write("/proc/self/setgroups", "deny").expect("error setting setgroups to 'deny'");
    std::fs::write("/proc/self/uid_map", format!("0 {} 1", user_id))
        .expect("error mapping user id");
    std::fs::write("/proc/self/gid_map", format!("0 {} 1", group_id))
        .expect("error mapping group id");

    match unsafe { fork() } {
        Ok(ForkResult::Parent { child, .. }) => {
            println!(
                "Continuing execution in parent process, new child has pid: {}",
                child
            );

            // TODO: handle gracefully container process exit.
            waitpid(child, None).unwrap();
        }
        Ok(ForkResult::Child) => {
            // We make the mount private explicitly, so any change in the new mount namespace is not propagated
            // to the host.
            mount(
                None::<&str>,
                "/",
                None::<&str>,
                MsFlags::MS_PRIVATE | MsFlags::MS_REC,
                None::<&str>,
            )
            .expect("make-rprivate failed");

            let root = oci_spec
                .root()
                .as_ref()
                .expect("error reading root object from config.json");

            // TODO: read 'readonly' field.
            let root_path = oci_spec
                .root()
                .as_ref()
                .expect("config.json has no root section")
                .path();
            let chroot_path = Path::new(bundle).join(root_path);
            chroot(&chroot_path).expect("chroot failed");

            // Change directory to the new root "/" in the provided bundle tree.
            chdir("/").expect("chdir failed");

            // Mount proc filesystem into /proc
            mount(
                Some("proc"),
                "/proc",
                Some("proc"),
                MsFlags::empty(),
                None::<&str>,
            )
            .expect("mount failed");

            // Set hostname in the new containerised process
            // TODO: this value is retrieved from the bundle config.json
            sethostname("mycontainer").expect("sethostname failed");

            // Shell for testing
            // TODO: exec process.args from config.json instead.
            execvp(c"/bin/sh", &[c"/bin/sh"]).expect("exec failed");
        }
        Err(_) => println!("Fork failed"),
    }
    print!("Bye from parent")
}
