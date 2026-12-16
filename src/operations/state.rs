use std::fs;

use nix::sys::signal;
use nix::unistd::Pid;

use oci_spec::runtime::{ContainerState, State};

pub fn state(id: &str, root: &str) -> Result<(), String> {
    let container_dir = format!("{}/{}", root, id);
    let state_content = fs::read_to_string(format!("{container_dir}/state.json"))
        .expect("error reading state.config");

    let mut state: State =
        serde_json::from_str(&state_content).expect("error deserializing state.json");
    let container_exists = match state.status() {
        ContainerState::Created | ContainerState::Running => true,
        _ => false,
    };
    if container_exists {
        let alive = match signal::kill(
            Pid::from_raw(state.pid().expect("error retieving child pid from state")),
            None,
        ) {
            Ok(_) => true,
            Err(nix::errno::Errno::EPERM) => true,
            Err(_) => false,
        };
        if !alive {
            state.set_status(ContainerState::Stopped);
            state
                .save(format!("{container_dir}/state.json"))
                .expect("error updating status.config for container");
        }
    }
    let state_serialized = serde_json::to_string_pretty(&state).expect("error serializing state");
    println!("{}", state_serialized);

    Ok(())
}
