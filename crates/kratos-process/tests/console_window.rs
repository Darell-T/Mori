#![cfg(windows)]

use std::os::windows::process::CommandExt as _;
use std::process::{Command, Stdio};

use kratos_process::command_without_window;
use windows_sys::Win32::System::Console::GetConsoleWindow;
use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

const TEST: &str = "a_command_without_window_opens_none_from_an_engine_without_a_console";
const PART: &str = "KRATOS_TEST_CONSOLE_PART";

#[allow(unsafe_code, reason = "GetConsoleWindow has no safe wrapper in std")]
fn has_console_window() -> bool {
    !unsafe { GetConsoleWindow() }.is_null()
}

#[tokio::test]
async fn a_command_without_window_opens_none_from_an_engine_without_a_console() {
    let this_test = std::env::current_exe().unwrap();
    let only_this_test = ["--exact", TEST, "--nocapture"];
    match std::env::var(PART).as_deref() {
        Ok("command") => assert!(!has_console_window(), "the command opened a window"),
        Ok("engine") => {
            let ran = command_without_window(this_test)
                .args(only_this_test)
                .env(PART, "command")
                .output()
                .await
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
        }
        _ => {
            let ran = Command::new(this_test)
                .args(only_this_test)
                .env(PART, "engine")
                .stdin(Stdio::null())
                .creation_flags(DETACHED_PROCESS)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
        }
    }
}
