use std::fs;
use std::io::Write;
use std::path::Path;

use oci_spec::runtime::{ContainerState, State};

pub fn start(id: &str, root: &str) -> Result<(), String> {
    let container_dir = format!("{}/{}", root, id);
    let fifo_path = format!("{}/exec.fifo", container_dir);

    let container_dir = format!("{}/{}", root, id);
    if !Path::new(&container_dir).exists() {
        // No state stored for the provided container id is handled as a non existing container.
        return Err(format!("container '{id}' does not exist"));
    }

    let state_content = fs::read_to_string(format!("{container_dir}/state.json"))
        .expect("error reading state.config");

    let mut state: State =
        serde_json::from_str(&state_content).expect("error deserializing state.json");

    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(&fifo_path)
        .unwrap_or_else(|_| panic!("container '{}' not found or not created", id));

    f.write_all(b"0").expect("writing to exec fifo failed");

    state.set_status(ContainerState::Running);
    state
        .save(format!("{container_dir}/state.json"))
        .expect("error updating status.config for container");

    Ok(())
}
