use tokio::process::Command;

#[cfg(windows)]
pub(crate) fn shell_command(command: &str) -> Command {
    let mut c = Command::new("cmd");
    c.raw_arg("/S")
        .raw_arg("/C")
        .raw_arg(format!("\"{command}\""));
    c
}

#[cfg(not(windows))]
pub(crate) fn shell_command(command: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", command]);
    c
}
