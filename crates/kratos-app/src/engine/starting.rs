use std::{
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use kratos_protocol::{HOME_VAR, engine_home};

use super::Engine;

const LAUNCH_WAIT: Duration = Duration::from_secs(15);
const LAUNCH_POLL: Duration = Duration::from_millis(200);
const PAUSE_BETWEEN_STARTS: Duration = Duration::from_secs(2);
const MOST_STARTS: usize = 3;
const STARTS_WITHIN: Duration = Duration::from_secs(600);
const LAST_WORDS_FILE: &str = "engine-last-words.txt";
const KEEPS_STOPPING: &str = "It keeps stopping soon after it starts.";
const NO_ANSWER: &str = "It started, but it didn't answer.";

#[derive(Default)]
pub(crate) struct Starts(Vec<Instant>);

impl Starts {
    fn take(&mut self, now: Instant) -> bool {
        self.0
            .retain(|start| now.duration_since(*start) < STARTS_WITHIN);
        let allowed = self.0.len() < MOST_STARTS;
        if allowed {
            self.0.push(now);
        }
        allowed
    }

    pub(crate) fn reach_engine(&mut self) -> Result<Engine, String> {
        self.reach(Engine::local, launch, PAUSE_BETWEEN_STARTS)
    }

    fn reach(
        &mut self,
        running: impl Fn() -> Option<Engine>,
        launch: impl Fn() -> Result<Engine, String>,
        pause: Duration,
    ) -> Result<Engine, String> {
        let mut problem = KEEPS_STOPPING.to_owned();
        loop {
            if let Some(engine) = running() {
                return Ok(engine);
            }
            if !self.take(Instant::now()) {
                return Err(problem);
            }
            match launch() {
                Ok(engine) => return Ok(engine),
                Err(reason) => problem = reason,
            }
            thread::sleep(pause);
        }
    }
}

fn launch() -> Result<Engine, String> {
    let last_words = engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref())
        .map(|home| home.join(LAST_WORDS_FILE));
    let mut engine = spawn(&program(), last_words.as_deref()).map_err(|error| {
        format!(
            "Kratos couldn't run its engine program, {}: {error}.",
            program().display()
        )
    })?;
    let deadline = Instant::now() + LAUNCH_WAIT;
    while Instant::now() < deadline {
        if let Some(engine) = Engine::local() {
            return Ok(engine);
        }
        if let Ok(Some(_)) = engine.try_wait() {
            return Err(last_words
                .and_then(|path| fs::read_to_string(path).ok())
                .and_then(|said| last_line(&said))
                .unwrap_or_else(|| KEEPS_STOPPING.to_owned()));
        }
        thread::sleep(LAUNCH_POLL);
    }
    Err(NO_ANSWER.to_owned())
}

fn spawn(program: &Path, last_words: Option<&Path>) -> io::Result<Child> {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(
        last_words
            .and_then(|path| File::create(path).ok())
            .map_or_else(Stdio::null, Stdio::from),
    );
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::{
            CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
        };
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command.spawn()
}

fn last_line(said: &str) -> Option<String> {
    said.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| format!("It said: {}.", line.trim_end_matches('.')))
}

fn program() -> PathBuf {
    let name = format!("kratos-engine{}", env::consts::EXE_SUFFIX);
    env::current_exe()
        .ok()
        .and_then(|own| own.parent().map(|folder| folder.join(&name)))
        .filter(|beside| beside.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::super::fake::FakeEngine;
    use super::*;

    #[test]
    fn an_engine_that_keeps_failing_is_started_three_times_and_then_left_alone() {
        let launches = Cell::new(0);
        let broken = || {
            launches.set(launches.get() + 1);
            Err("It said: the port is taken".to_owned())
        };
        let mut starts = Starts::default();
        let problem = starts.reach(|| None, broken, Duration::ZERO).err();
        assert_eq!(problem.as_deref(), Some("It said: the port is taken"));
        assert_eq!(launches.get(), MOST_STARTS);
        let problem = starts.reach(|| None, broken, Duration::ZERO).err();
        assert_eq!(problem.as_deref(), Some(KEEPS_STOPPING));
        assert_eq!(launches.get(), MOST_STARTS);
    }

    #[test]
    fn an_engine_that_starts_and_stops_again_runs_out_of_starts_too() {
        let fake = FakeEngine::start();
        let mut starts = Starts::default();
        for _ in 0..MOST_STARTS {
            assert!(
                starts
                    .reach(|| None, || Ok(fake.engine()), Duration::ZERO)
                    .is_ok()
            );
        }
        assert!(
            starts
                .reach(|| None, || Ok(fake.engine()), Duration::ZERO)
                .is_err()
        );
    }

    #[test]
    fn a_running_engine_is_used_and_costs_no_start() {
        let fake = FakeEngine::start();
        let mut starts = Starts::default();
        for _ in 0..=MOST_STARTS {
            let reached = starts.reach(
                || Some(fake.engine()),
                || Err("one is already running".to_owned()),
                Duration::ZERO,
            );
            assert!(reached.is_ok());
        }
    }

    #[test]
    fn starts_are_allowed_again_after_a_while() {
        let first = Instant::now();
        let mut starts = Starts::default();
        for _ in 0..MOST_STARTS {
            assert!(starts.take(first));
        }
        assert!(!starts.take(first + Duration::from_secs(1)));
        assert!(starts.take(first + STARTS_WITHIN));
    }

    #[test]
    fn the_last_thing_the_engine_said_is_the_reason() {
        assert_eq!(
            last_line("warming up\ncannot listen on 127.0.0.1:4200\n\n").as_deref(),
            Some("It said: cannot listen on 127.0.0.1:4200.")
        );
        assert_eq!(last_line("\n"), None);
    }
}
