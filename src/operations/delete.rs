use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::fs;

use oci_spec::runtime::{ContainerState, State};

pub fn delete(id: &str, root: &str, force: &bool) -> Result<(), String> {
    if id.is_empty() {
        return Err("container id empty".to_string());
    }

    let container_dir = format!("{}/{}", root, id);
    let state_content = fs::read_to_string(format!("{container_dir}/state.json"))
        .expect("error reading state.config");

    let state: State =
        serde_json::from_str(&state_content).expect("error deserializing state.json");

    let pid = Pid::from_raw(state.pid().expect("error retieving child pid from state"));

    let alive = match kill(pid, None) {
        Ok(_) => true,
        Err(nix::errno::Errno::EPERM) => true,
        Err(_) => false,
    };

    let status = if alive {
        state.status().clone()
    } else {
        // Process is not alive when checking it so we can assume the process is Stopped at least.
        ContainerState::Stopped
    };

    if !force && !matches!(status, ContainerState::Created | ContainerState::Stopped) {
        return Err("container is not in the expected state".to_string());
    }

    if alive {
        kill(pid, Signal::SIGKILL).ok();
    }

    fs::remove_dir_all(container_dir).expect("error removing contianer dir");

    Ok(())
}
