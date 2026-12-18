use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use oci_spec::runtime::{ContainerState, State};
use std::fs;
use std::str;
use std::str::FromStr;

pub fn kill(id: &str, signal: &str, root: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("container id empty".to_string());
    }
    let container_dir = format!("{}/{}", root, id);
    let state_content = fs::read_to_string(format!("{container_dir}/state.json"))
        .expect("error reading state.config");

    let state: State =
        serde_json::from_str(&state_content).expect("error deserializing state.json");

    let pid = Pid::from_raw(state.pid().expect("error retieving child pid from state"));

    let alive = match signal::kill(pid, None) {
        Ok(_) => true,
        Err(nix::errno::Errno::EPERM) => true,
        Err(_) => false,
    };

    let status = if alive {
        state.status().clone()
    } else {
        ContainerState::Stopped
    };
    if !matches!(status, ContainerState::Created | ContainerState::Running) {
        return Err(format!("cannot signal container in state {:?}", status));
    }

    let normalized = if signal.starts_with("SIG") {
        signal.to_string()
    } else {
        format!("SIG{signal}")
    };

    let sig: Signal = normalized
        .parse()
        .map_err(|_| format!("invalid signal: {signal}"))?;

    signal::kill(pid, sig).map_err(|e| format!("sending signal failed: {e}"))?;

    Ok(())
}
