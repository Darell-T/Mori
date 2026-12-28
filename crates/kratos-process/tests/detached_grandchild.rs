use std::process::Stdio;
use std::time::{Duration, Instant};

use fake_agents::process_is_running;
use kratos_process::OwnedChild;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

const ROLE: &str = "KRATOS_TEST_DETACHED_ROLE";
const TEST: &str = "ending_the_tree_ends_a_grandchild_that_left_its_parent_s_group";
const FOREVER: Duration = Duration::from_secs(300);
const GONE_WITHIN: Duration = Duration::from_secs(20);

fn start_a_detached_grandchild() -> u32 {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, "grandchild")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn().unwrap().id()
}

fn play_a_role() -> bool {
    match std::env::var(ROLE).as_deref() {
        Ok("grandchild") => std::thread::sleep(FOREVER),
        Ok(_) => {
            println!("grandchild: {}", start_a_detached_grandchild());
            std::thread::sleep(FOREVER);
        }
        Err(_) => return false,
    }
    true
}

async fn grandchild_id(owner: &mut OwnedChild) -> u32 {
    let mut lines = BufReader::new(owner.take_stdout().unwrap()).lines();
    loop {
        let line = lines.next_line().await.unwrap().expect("the child reports");
        if let Some((_, id)) = line.split_once("grandchild: ") {
            return id.trim().parse().unwrap();
        }
    }
}

#[tokio::test]
async fn ending_the_tree_ends_a_grandchild_that_left_its_parent_s_group() {
    if play_a_role() {
        return;
    }
    #[cfg(windows)]
    kratos_process::contain_current_process().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, "child")
        .stdout(Stdio::piped());
    let mut owner = OwnedChild::spawn(command).unwrap();
    let grandchild = tokio::time::timeout(GONE_WITHIN, grandchild_id(&mut owner))
        .await
        .expect("the child starts its grandchild");
    assert!(process_is_running(grandchild));

    owner.end_tree().unwrap();

    let ended = Instant::now();
    while process_is_running(grandchild) {
        assert!(
            ended.elapsed() < GONE_WITHIN,
            "the detached grandchild {grandchild} outlived its tree"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
