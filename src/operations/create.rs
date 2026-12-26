use caps::{CapSet, Capability};
use nix::sys::resource::{Resource, setrlimit};
use std::collections::HashSet;
use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::str::FromStr;

use crate::linux::cgroups;

use nix::fcntl::{OFlag, open};
use nix::sys::stat::{Mode, SFlag, makedev, mknod};
use nix::unistd::mkfifo;
use std::os::unix::fs::symlink;

use nix::sched::{CloneFlags, unshare};
use nix::{
    mount::{MsFlags, mount},
    unistd::{ForkResult, chdir, chroot, execvpe, fork, getgid, getuid, sethostname},
};
use oci_spec::runtime::Capability as SpecCapability;
use oci_spec::runtime::{
    ContainerState, LinuxCapabilities, LinuxNamespaceType, Mount, PosixRlimit, PosixRlimitType,
    Spec, State,
};
pub fn create(id: &str, bundle: &str, root: &str) -> Result<(), String> {
    let container_dir = format!("{}/{}", root, id);
    if Path::new(&container_dir).exists() {
        return Err(format!("container '{}' already exists", id));
    }

    std::fs::create_dir_all(&container_dir).expect("creating container state dir failed");

    let oci_spec =
        Spec::load(format!("{}/config.json", bundle)).expect("error loading config.json");

    let mut state = State::default();
    state.set_status(ContainerState::Creating);
    state.set_id(id.to_string());
    state.set_bundle(Path::new(bundle).to_path_buf());
    state.set_version(oci_spec.version().to_string());
    state
        .save(format!("{container_dir}/state.json"))
        .expect("error creatiing status.config for container");

    let fifo_path = format!("{}/exec.fifo", container_dir);
    mkfifo(fifo_path.as_str(), Mode::S_IRUSR | Mode::S_IWUSR).expect("creating exec fifo failed");

    let mut unshare_flags = CloneFlags::empty();
    let namespaces = oci_spec
        .linux()
        .as_ref()
        .unwrap()
        .namespaces()
        .as_ref()
        .unwrap();
    for ns in namespaces {
        match ns.typ() {
            LinuxNamespaceType::Uts => unshare_flags |= CloneFlags::CLONE_NEWUTS,
            LinuxNamespaceType::Pid => unshare_flags |= CloneFlags::CLONE_NEWPID,
            LinuxNamespaceType::Mount => unshare_flags |= CloneFlags::CLONE_NEWNS,
            LinuxNamespaceType::Network => unshare_flags |= CloneFlags::CLONE_NEWNET,
            LinuxNamespaceType::User => unshare_flags |= CloneFlags::CLONE_NEWUSER,
            LinuxNamespaceType::Ipc => unshare_flags |= CloneFlags::CLONE_NEWIPC,
            LinuxNamespaceType::Cgroup => unshare_flags |= CloneFlags::CLONE_NEWCGROUP,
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
    // Note: a network namespace will create a namespace with only 'lo' interface. In order to communicate the
    // namespace with outside, we need to create a veth pair and configure the expected ips and routes for it.
    unshare(unshare_flags).expect("error creating namespaces");

    if unshare_flags.contains(CloneFlags::CLONE_NEWUSER) {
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
    }

    match unsafe { fork() } {
        Ok(ForkResult::Parent { child, .. }) => {
            println!(
                "Continuing execution in parent process, new child has pid: {}",
                child
            );

            if let Some(linux_spec) = oci_spec.linux() {
                cgroups::set(id, linux_spec, child.as_raw())?;
            }

            state.set_pid(Some(child.as_raw()));
            // TODO: parent should report 'Created' once the child process report everything is ready for the 'start' command.
            state.set_status(ContainerState::Created);
            state
                .save(format!("{container_dir}/state.json"))
                .expect("error updating status.config for container");

            // We left child process orphan, waiting for an 'start' signal.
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
            // We use container's root filesystem as target for the declared mounts.
            set_mounts(mounts, &chroot_path);

            // We need to get the file descriptor for the fifo file before chroot, as the fifo file is in the host filesystem. This descriptor
            // can be used later even if the root filesystem change.
            let fifo_fd = open(fifo_path.as_str(), OFlag::O_PATH, Mode::empty())
                .expect("opening exec fifo failed");
            // Change the root filesystem for the container's process.
            chroot(&chroot_path).expect("chroot failed");

            set_default_symlinks();
            set_default_devices();

            if let Some(hostname) = oci_spec.hostname() {
                sethostname(hostname).expect("sethostname failed");
            }

            let mut c_args: Option<Vec<CString>> = None;
            let mut c_env: Vec<CString> = Vec::new();
            // Process can be empty. Only set chdir and capabilities if there are values within 'process' key.
            if let Some(process) = oci_spec.process() {
                chdir(process.cwd()).expect("chdir failed");
                set_capabilities(process.capabilities());
                set_rlimit(process.rlimits());

                if let Some(args) = process.args() {
                    c_args = Some(
                        args.iter()
                            .map(|a| {
                                CString::new(a.as_str()).expect("argument contains a null byte")
                            })
                            .collect(),
                    );
                }
                if let Some(env) = process.env() {
                    c_env = env
                        .iter()
                        .map(|v| CString::new(v.as_str()).expect("env var contains a null byte"))
                        .collect();
                }
            }

            // We can use the fifo fd as the fd from the parent is mounted in /proc
            let path = format!("/proc/self/fd/{}", fifo_fd.as_raw_fd());
            let _ = std::fs::File::open(&path).expect("waiting on exec fifo failed");

            match c_args {
                Some(a) if !a.is_empty() => {
                    execvpe(&a[0], &a, &c_env).expect("exec failed");
                }
                // nothing left to do.
                _ => std::process::exit(0),
            }
        }
        Err(_) => println!("Fork failed"),
    }
    Ok(())
}

fn set_default_devices() {
    const DEFAULT_DEVICES: [(&str, u64, u64); 6] = [
        ("/dev/null", 1, 3),
        ("/dev/zero", 1, 5),
        ("/dev/full", 1, 7),
        ("/dev/random", 1, 8),
        ("/dev/urandom", 1, 9),
        ("/dev/tty", 5, 0),
    ];

    for (path, major, minor) in DEFAULT_DEVICES {
        mknod(
            path,
            SFlag::S_IFCHR,
            Mode::from_bits_truncate(0o666),
            makedev(major, minor),
        )
        .unwrap_or_else(|e| panic!("creating device {path} failed: {e}"));
    }
}

fn set_default_symlinks() {
    const DEFAULT_SYMLINKS: [(&str, &str); 5] = [
        ("/proc/self/fd", "/dev/fd"),
        ("/proc/self/fd/0", "/dev/stdin"),
        ("/proc/self/fd/1", "/dev/stdout"),
        ("/proc/self/fd/2", "/dev/stderr"),
        ("pts/ptmx", "/dev/ptmx"),
    ];
    for (source, link) in DEFAULT_SYMLINKS {
        symlink(source, link).unwrap_or_else(|e| panic!("creating symlink {link} failed: {e}"));
    }
}

fn set_rlimit(rlimits: &Option<Vec<PosixRlimit>>) {
    let Some(rlimits) = rlimits else { return };
    for rlimit in rlimits {
        let resource = match rlimit.typ() {
            PosixRlimitType::RlimitCpu => Resource::RLIMIT_CPU,
            PosixRlimitType::RlimitFsize => Resource::RLIMIT_FSIZE,
            PosixRlimitType::RlimitData => Resource::RLIMIT_DATA,
            PosixRlimitType::RlimitStack => Resource::RLIMIT_STACK,
            PosixRlimitType::RlimitCore => Resource::RLIMIT_CORE,
            PosixRlimitType::RlimitRss => Resource::RLIMIT_RSS,
            PosixRlimitType::RlimitNproc => Resource::RLIMIT_NPROC,
            PosixRlimitType::RlimitNofile => Resource::RLIMIT_NOFILE,
            PosixRlimitType::RlimitMemlock => Resource::RLIMIT_MEMLOCK,
            PosixRlimitType::RlimitAs => Resource::RLIMIT_AS,
            PosixRlimitType::RlimitLocks => Resource::RLIMIT_LOCKS,
            PosixRlimitType::RlimitSigpending => Resource::RLIMIT_SIGPENDING,
            PosixRlimitType::RlimitMsgqueue => Resource::RLIMIT_MSGQUEUE,
            PosixRlimitType::RlimitNice => Resource::RLIMIT_NICE,
            PosixRlimitType::RlimitRtprio => Resource::RLIMIT_RTPRIO,
            PosixRlimitType::RlimitRttime => Resource::RLIMIT_RTTIME,
        };
        setrlimit(resource, rlimit.soft(), rlimit.hard())
            .unwrap_or_else(|e| panic!("setting {:?} failed: {}", resource, e));
    }
}

fn set_capabilities(capabilities: &Option<LinuxCapabilities>) {
    let Some(spec_caps) = capabilities else {
        return;
    };

    // We need first to set bounding caps as it requires 'CAP_SETPCAP' cap enabled and setting 'effective' may drop
    // this capabiliy which would make impossible to set the bounding caps later.
    apply_bounding(spec_caps.bounding());
    // 'inheritable' starts empty and is being expanded, and the kernel only allows adding capabilities that are
    // already in the current 'permitted' set. Doing it while 'permitted' is still full means any capability from
    // the config is accepted.
    apply(spec_caps.inheritable(), CapSet::Inheritable);
    // 'effective' starts with all caps enabled so setting the effective caps means reducing or equalizing them. The
    // kernel requires effective ⊆ permitted at all times. Lowering 'permitted' first would leave effective holding
    // capabilities that are no longer permitted, which the kernel rejects with EPERM.
    apply(spec_caps.effective(), CapSet::Effective);

    apply(spec_caps.permitted(), CapSet::Permitted);
    // Kernel rule: We need to set 'ambients' caps once 'inheritble' and 'permitted' are set.
    apply(spec_caps.ambient(), CapSet::Ambient);
}

fn apply(spec_set: &Option<HashSet<SpecCapability>>, cap_set: CapSet) {
    let Some(spec_set) = spec_set else { return };
    let converted: HashSet<caps::Capability> = convert(spec_set);

    caps::set(None, cap_set, &converted)
        .unwrap_or_else(|e| panic!("setting {:?} caps failed: {}", cap_set, e));
}

fn apply_bounding(spec_set: &Option<HashSet<SpecCapability>>) {
    let Some(spec_set) = spec_set else { return };
    let wanted: HashSet<Capability> = convert(spec_set);

    let current = caps::read(None, CapSet::Bounding).expect("reading bounding set failed");
    // By design for security reasons, bounding caps cannot be set, only dropped one by one from the current set
    for cap in current {
        if !wanted.contains(&cap) {
            caps::drop(None, CapSet::Bounding, cap)
                .unwrap_or_else(|e| panic!("dropping {:?} from bounding failed: {}", cap, e));
        }
    }
}

// convert adds 'CAP_' prefix to the oci-spec enum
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
        // Mount over the bundle rootfs.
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
        // From mount(2): "The remaining bits (other than MS_REC, described below) in the mountflags argument are also ignored."
        mount(m_source, &full_target, m_type, m_flags, m_data)
            .unwrap_or_else(|e| panic!("mount {:?} failed: {}", m_target, e));
    }
}
