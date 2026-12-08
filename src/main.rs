use caps::{CapSet, Capability};
use std::collections::HashSet;
use std::ffi::CString;
use std::path::Path;
use std::str::FromStr;

use clap::{Parser, Subcommand};
use nix::sched::{CloneFlags, unshare};
use nix::{
    mount::{MsFlags, mount},
    sys::wait::waitpid,
    unistd::{ForkResult, chdir, chroot, execvp, fork, getgid, getuid, sethostname},
};
use oci_spec::runtime::Capability as SpecCapability;
use oci_spec::runtime::{LinuxCapabilities, LinuxNamespaceType, Mount, Spec};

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
            let root_path = oci_spec
                .root()
                .as_ref()
                .expect("config.json has no root section")
                .path();
            let chroot_path = Path::new(bundle).join(root_path);

            let mounts = oci_spec
                .mounts()
                .as_ref()
                .expect("error reading mounts from config.json");
            set_mounts(mounts, &chroot_path);

            // TODO: read 'readonly' field.
            let root_path = oci_spec
                .root()
                .as_ref()
                .expect("config.json has no root section")
                .path();
            let chroot_path = Path::new(bundle).join(root_path);
            chroot(&chroot_path).expect("chroot failed");

            // Change directory to the new root "/" in the provided bundle tree.
            let cwd = oci_spec
                .process()
                .as_ref()
                .expect("error retrieving process.cwd from config.json")
                .cwd();
            chdir(cwd).expect("chdir failed");

            let hostname = oci_spec
                .hostname()
                .as_ref()
                .expect("error retrieving hostname from config.json");
            // TODO: handle optional value without fail
            sethostname(hostname).expect("sethostname failed");

            let capabilities = oci_spec.process().as_ref().unwrap().capabilities();
            set_capabilities(capabilities);

            let args = oci_spec
                .process()
                .as_ref()
                .expect("error retrieving process")
                .args();

            let c_args: Vec<CString> = args
                .as_ref()
                .expect("msg")
                .iter()
                .map(|a| CString::new(a.as_str()).expect("argument contains a null byte"))
                .collect();
            execvp(&c_args[0], &c_args).expect("config.json has no process.args");
        }
        Err(_) => println!("Fork failed"),
    }
    print!("Bye from parent")
}

fn set_capabilities(capabilities: &Option<LinuxCapabilities>) {
    let Some(spec_caps) = capabilities else {
        return;
    };

    apply_bounding(spec_caps.bounding());
    apply(spec_caps.inheritable(), CapSet::Inheritable);
    apply(spec_caps.effective(), CapSet::Effective);
    apply(spec_caps.permitted(), CapSet::Permitted);
    apply(spec_caps.ambient(), CapSet::Ambient);
}

fn apply(spec_set: &Option<HashSet<SpecCapability>>, cap_set: CapSet) {
    let Some(spec_set) = spec_set else { return };

    let converted: HashSet<caps::Capability> = spec_set
        .iter()
        .map(|c| {
            caps::Capability::from_str(&format!("CAP_{}", c))
                .unwrap_or_else(|_| panic!("unknown capability: {}", c))
        })
        .collect();

    caps::set(None, cap_set, &converted)
        .unwrap_or_else(|e| panic!("setting {:?} caps failed: {}", cap_set, e));
}

fn apply_bounding(spec_set: &Option<HashSet<SpecCapability>>) {
    let Some(spec_set) = spec_set else { return };
    let wanted = convert(spec_set); // la conversión que ya tienes

    let current = caps::read(None, CapSet::Bounding).expect("reading bounding set failed");

    for cap in current {
        if !wanted.contains(&cap) {
            caps::drop(None, CapSet::Bounding, cap)
                .unwrap_or_else(|e| panic!("dropping {:?} from bounding failed: {}", cap, e));
        }
    }
}

fn convert(spec_set: &HashSet<SpecCapability>) -> HashSet<caps::Capability> {
    spec_set
        .iter()
        .map(|c| {
            caps::Capability::from_str(&format!("CAP_{}", c))
                .unwrap_or_else(|_| panic!("unknown capability: {}", c))
        })
        .collect()
}

fn set_mounts(mounts: &Vec<Mount>, rootfs: &Path) {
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

    for c_mount in mounts {
        let m_source = c_mount.source().as_deref();
        let m_target = c_mount.destination();
        let rel = m_target.strip_prefix("/").unwrap_or(m_target);
        let full_target = rootfs.join(rel);

        // Ensure target path exists
        let source_is_file = m_source.map(|p| p.is_file()).unwrap_or(false);
        if source_is_file {
            if let Some(parent) = full_target.parent() {
                std::fs::create_dir_all(parent)
                    .expect("error ensuring target mount parent directory");
            }
            std::fs::File::create(&full_target).expect("error ensuring target mount file");
        } else {
            std::fs::create_dir_all(&full_target).expect("error ensuring target mount directory");
        }

        // From spec: "filesystem types supported by the kernel as listed in /proc/filesystems".
        let mut m_type = c_mount.typ().as_deref();

        let mut m_flags = MsFlags::empty();
        let mut m_data = Vec::new();
        if let Some(m_options) = c_mount.options() {
            for o in m_options {
                // From OCI spec: For bind mounts (when options include either bind or rbind), the type is a dummy, often "none"
                // (not listed in /proc/filesystems).
                if o == "bind" || o == "rbind" {
                    m_type = None;
                }
                match o.as_str() {
                    "async" => m_flags.remove(MsFlags::MS_SYNCHRONOUS),
                    "atime" => m_flags.remove(MsFlags::MS_NOATIME),
                    "bind" => m_flags |= MsFlags::MS_BIND,
                    "defaults" => m_flags |= MsFlags::empty(),
                    "dev" => m_flags.remove(MsFlags::MS_NODEV),
                    "diratime" => m_flags.remove(MsFlags::MS_NODIRATIME),
                    "dirsync" => m_flags |= MsFlags::MS_DIRSYNC,
                    "exec" => m_flags.remove(MsFlags::MS_NOEXEC),
                    "iversion" => m_flags |= MsFlags::MS_I_VERSION,
                    "lazytime" => m_flags |= MsFlags::MS_LAZYTIME,
                    "loud" => m_flags.remove(MsFlags::MS_SILENT),
                    "mand" => m_flags |= MsFlags::MS_MANDLOCK,
                    "noatime" => m_flags |= MsFlags::MS_NOATIME,
                    "nodev" => m_flags |= MsFlags::MS_NODEV,
                    "nodiratime" => m_flags |= MsFlags::MS_NODIRATIME,
                    "noexec" => m_flags |= MsFlags::MS_NOEXEC,
                    "noiversion" => m_flags.remove(MsFlags::MS_I_VERSION),
                    "nolazytime" => m_flags.remove(MsFlags::MS_LAZYTIME),
                    "nomand" => m_flags.remove(MsFlags::MS_MANDLOCK),
                    "norelatime" => m_flags.remove(MsFlags::MS_RELATIME),
                    "nostrictatime" => m_flags.remove(MsFlags::MS_STRICTATIME),
                    "nosuid" => m_flags |= MsFlags::MS_NOSUID,
                    "ro" => m_flags |= MsFlags::MS_RDONLY,
                    "rw" => m_flags.remove(MsFlags::MS_RDONLY),
                    "rbind" => m_flags |= MsFlags::MS_BIND | MsFlags::MS_REC,
                    // TODO: MS_NOSYMFOLLOW (kernel 5.10+) not available in nix 0.29.
                    //"nosymfollow" => m_flags |= MsFlags::MS_NOSYMFOLLOW,
                    "private" => m_flags |= MsFlags::MS_PRIVATE,
                    "strictatime" => m_flags |= MsFlags::MS_STRICTATIME,
                    "relatime" => m_flags |= MsFlags::MS_RELATIME,
                    // TODO: use mount_setattr(2) to set recursive properties
                    other => m_data.push(other.to_string()),
                }
            }
        }

        let m_data_str = m_data.join(",");
        let m_data = if m_data_str.is_empty() {
            None
        } else {
            Some(m_data_str.as_str())
        };

        // TODO: honor "ro" for binds. Currently are mounted "rw"
        // From mount(2): "The remaining bits (other than MS_REC, described below) in the mountflags argument are also ignored.""

        // Mount over the bundle rootfs.

        mount(m_source, &full_target, m_type, m_flags, m_data)
            .unwrap_or_else(|e| panic!("mount {:?} failed: {}", m_target, e));
    }
}
