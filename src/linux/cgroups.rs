use oci_spec::runtime::Linux;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";

pub fn set(id: &str, linux_spec: &Linux, pid: i32) -> Result<(), String> {
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        return Err(
            "cgroups v2 not available: /sys/fs/cgroup is not a unified hierarchy".to_string(),
        );
    }

    let full_path = match linux_spec.cgroups_path() {
        Some(p) if p.is_absolute() => {
            // "/foo/bar" -> "/sys/fs/cgroup/foo/bar"
            Path::new(CGROUP_ROOT).join(p.strip_prefix("/").unwrap_or(p))
        }
        Some(p) => {
            // "foo/bar" -> "/sys/fs/cgroup/cage/foo/bar"
            Path::new(CGROUP_ROOT).join("cage").join(p)
        }
        None => Path::new(CGROUP_ROOT).join("cage").join(id),
    };

    create_cgroup(&full_path)?;

    if let Some(resources) = linux_spec.resources() {
        if let Some(pids) = resources.pids() {
            fs::write(full_path.join("pids.max"), pids.limit().to_string())
                .map_err(|e| format!("writing pids.max: {e}"))?;
        }
    }

    let procs = full_path.join("cgroup.procs");
    println!(
        "writing to {} (exists: {})",
        procs.display(),
        procs.exists()
    );

    fs::write(full_path.join("cgroup.procs"), pid.to_string())
        .map_err(|e| format!("adding pid {pid} to cgroup: {e}"))?;

    Ok(())
}

/// Creates the cgroup directory tree, enabling controllers at every level.
fn create_cgroup(full_path: &Path) -> Result<(), String> {
    let relative = full_path
        .strip_prefix(CGROUP_ROOT)
        .map_err(|_| format!("{} is not under {CGROUP_ROOT}", full_path.display()))?;

    let mut current = PathBuf::from(CGROUP_ROOT);

    for component in relative.components() {
        enable_controllers(&current)?;
        current = current.join(component);

        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("creating cgroup {}: {e}", current.display())),
        }
    }

    Ok(())
}

/// Enables every available controller for the children of this cgroup.
fn enable_controllers(dir: &Path) -> Result<(), String> {
    let available = fs::read_to_string(dir.join("cgroup.controllers"))
        .map_err(|e| format!("reading controllers in {}: {e}", dir.display()))?;

    for controller in available.split_whitespace() {
        // One write per controller on purpose: the kernel rejects the whole
        // line if a single one cannot be enabled.
        let _ = fs::write(dir.join("cgroup.subtree_control"), format!("+{controller}"));
    }

    Ok(())
}
