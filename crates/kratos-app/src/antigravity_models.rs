use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{PoisonError, RwLock},
    thread,
    time::{Duration, Instant},
};

use crate::{
    cli,
    effort::Effort,
    provider::{Model, Provider},
};

pub(crate) const AGY_PICKS: Model = Model {
    subscription: Provider::Antigravity,
    maker: Provider::Antigravity,
    name: "Default model",
    engine_name: None,
    context: "",
    efforts: &[],
};
const NOT_A_MODEL: &str = "orchestrator";
const EFFORT_ENDINGS: [(&str, &str, Effort); 4] = [
    ("-low", " (Low)", Effort::Low),
    ("-medium", " (Medium)", Effort::Medium),
    ("-high", " (High)", Effort::High),
    ("-xhigh", " (XHigh)", Effort::ExtraHigh),
];

const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const LOOK_AGAIN: Duration = Duration::from_millis(25);

pub(crate) fn said_by(program: &Path, args: &[&str]) -> io::Result<String> {
    match answer(program, args, ANSWER_WITHIN)? {
        Answer::Succeeded(words) => Ok(words),
        Answer::Refused(words) => Err(io::Error::other(words)),
        Answer::Late => Err(io::ErrorKind::TimedOut.into()),
    }
}

enum Answer {
    Succeeded(String),
    Refused(String),
    Late,
}

fn answer(program: &Path, args: &[&str], within: Duration) -> io::Result<Answer> {
    let mut child = cli::command(program)
        .args(args)
        .current_dir(env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if !ends_within(&mut child, within)? {
        child.kill()?;
        child.wait()?;
        return Ok(Answer::Late);
    }
    let said = child.wait_with_output()?;
    if said.status.success() {
        return Ok(Answer::Succeeded(
            String::from_utf8_lossy(&said.stdout).into_owned(),
        ));
    }
    let mut words = String::from_utf8_lossy(&[said.stdout, said.stderr].concat()).into_owned();
    words.retain(|letter| !letter.is_whitespace());
    Ok(Answer::Refused(words))
}

fn ends_within(child: &mut Child, limit: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(LOOK_AGAIN);
    }
    Ok(true)
}

static LISTED: RwLock<&[Model]> = RwLock::new(&[]);

struct Row {
    engine_name: String,
    name: String,
    efforts: Vec<Effort>,
}

pub(crate) fn listed() -> &'static [Model] {
    *LISTED.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn usual() -> Model {
    listed().first().copied().unwrap_or(AGY_PICKS)
}

pub(crate) fn cache_path(settings_path: &Path) -> PathBuf {
    settings_path.with_file_name("antigravity-models.txt")
}

pub(crate) fn load_cached(path: &Path) {
    if let Ok(answer) = fs::read_to_string(path) {
        list(&answer);
    }
}

pub(crate) fn unlisted(engine_name: &str, effort: Option<Effort>) -> Model {
    let row = Row {
        engine_name: engine_name.to_owned(),
        name: engine_name.to_owned(),
        efforts: effort.into_iter().collect(),
    };
    row.into_model()
}

pub(crate) fn refresh(program: &Path, cache: Option<&Path>) -> io::Result<()> {
    let answer = said_by(program, &["models"])?;
    if list(&answer)
        && let Some(cache) = cache
        && let Err(error) = crate::saved::write_atomic(cache, answer)
    {
        eprintln!("kratos: Antigravity's models were not saved: {error}");
    }
    Ok(())
}

fn list(answer: &str) -> bool {
    let rows = rows(answer);
    let is_new = !rows.is_empty() && !rows.iter().map(Row::shown).eq(listed().iter().map(shown));
    if is_new {
        let models: Vec<Model> = rows.into_iter().map(Row::into_model).collect();
        *LISTED.write().unwrap_or_else(PoisonError::into_inner) = models.leak();
    }
    is_new
}

fn shown(model: &Model) -> (Option<&str>, &str, &[Effort]) {
    (model.engine_name, model.name, model.efforts)
}

impl Row {
    fn shown(&self) -> (Option<&str>, &str, &[Effort]) {
        (Some(&self.engine_name), &self.name, &self.efforts)
    }

    fn into_model(self) -> Model {
        Model {
            name: self.name.leak(),
            engine_name: Some(self.engine_name.leak()),
            efforts: self.efforts.leak(),
            ..AGY_PICKS
        }
    }
}

fn rows(answer: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for line in answer.lines() {
        let Some((id, label)) = line.trim().split_once('\t') else {
            continue;
        };
        if id.contains(NOT_A_MODEL) {
            continue;
        }
        let (engine_name, name, effort) = without_effort(id, label);
        let place = rows.iter().position(|row| row.engine_name == engine_name);
        let place = place.unwrap_or_else(|| {
            rows.push(Row {
                engine_name: engine_name.to_owned(),
                name: name.to_owned(),
                efforts: Vec::new(),
            });
            rows.len() - 1
        });
        rows[place].efforts.extend(effort);
    }
    for row in &mut rows {
        row.efforts.sort_by(|a, b| a.stop().total_cmp(&b.stop()));
        row.efforts.dedup();
    }
    rows
}

fn without_effort<'a>(id: &'a str, label: &'a str) -> (&'a str, &'a str, Option<Effort>) {
    EFFORT_ENDINGS
        .into_iter()
        .find_map(|(id_ending, label_ending, effort)| {
            let id = id.strip_suffix(id_ending)?;
            let label = label.strip_suffix(label_ending)?;
            Some((id, label, Some(effort)))
        })
        .unwrap_or((id, label, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_model_gets_a_row_with_the_levels_agy_offers_for_it() {
        let answer = "gemini-4-neon-high\tGemini Neon (High)\n\
                      gemini-4-neon-xhigh\tGemini Neon (XHigh)\n\
                      gemini-4-neon-low\tGemini Neon (Low)\n\
                      gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
                      claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)\r\n\
                      claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n\
                      a line that is not a model\n";
        let rows = rows(answer);
        let shown: Vec<_> = rows.iter().map(Row::shown).collect();
        assert_eq!(
            shown,
            [
                (
                    Some("gemini-4-neon"),
                    "Gemini Neon",
                    &[Effort::Low, Effort::High, Effort::ExtraHigh][..]
                ),
                (
                    Some("claude-sonnet-5-5"),
                    "Claude Sonnet 5.5",
                    &[Effort::Low, Effort::Medium][..]
                ),
            ]
        );
    }

    #[test]
    fn an_answer_with_no_models_keeps_the_list_that_was_there() {
        assert!(!list("Please sign in to view available models."));
        assert_eq!(usual(), listed().first().copied().unwrap_or(AGY_PICKS));
    }
}
