use kratos_protocol::{Problem, ProblemPlace};

pub(super) const HOW_TO_ANSWER: &str = "End your answer with one line for each problem, written \
exactly like this:\nPROBLEM src/file.rs:12 | what goes wrong\nWrite PROBLEM - | what goes wrong \
when it belongs to no single place. If nothing needs fixing, end with this line alone:\n\
NOTHING TO FIX";

const PROBLEM: &str = "PROBLEM ";
const NOTHING_TO_FIX: &str = "NOTHING TO FIX";

pub(super) enum Findings {
    Nothing,
    Problems(Vec<Problem>),
    Unreadable,
}

pub(super) fn read_findings(answer: &str) -> Findings {
    let lines: Vec<&str> = answer.lines().map(without_markup).collect();
    let problems: Vec<Problem> = lines.iter().filter_map(|line| problem(line)).collect();
    if !problems.is_empty() {
        Findings::Problems(problems)
    } else if lines
        .iter()
        .any(|line| line.trim_end_matches('.') == NOTHING_TO_FIX)
    {
        Findings::Nothing
    } else {
        Findings::Unreadable
    }
}

fn without_markup(line: &str) -> &str {
    line.trim_matches(|c: char| c.is_whitespace() || ['*', '-', '`'].contains(&c))
}

fn problem(line: &str) -> Option<Problem> {
    let (place, what) = line.strip_prefix(PROBLEM)?.split_once('|')?;
    let what = what.trim().to_owned();
    (!what.is_empty()).then(|| Problem {
        what,
        place: place_of(without_markup(place)),
    })
}

fn place_of(place: &str) -> Option<ProblemPlace> {
    if place.is_empty() {
        return None;
    }
    let (file, line) = match place.rsplit_once(':') {
        Some((file, line)) => match line.split('-').next().and_then(|line| line.parse().ok()) {
            Some(line) => (file, Some(line)),
            None => (place, None),
        },
        None => (place, None),
    };
    Some(ProblemPlace {
        file: file.to_owned(),
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type Place = (String, Option<u32>);

    fn problems(answer: &str) -> Vec<(String, Option<Place>)> {
        match read_findings(answer) {
            Findings::Problems(problems) => problems
                .into_iter()
                .map(|problem| {
                    let place = problem.place.map(|place| (place.file, place.line));
                    (problem.what, place)
                })
                .collect(),
            Findings::Nothing | Findings::Unreadable => Vec::new(),
        }
    }

    #[test]
    fn each_problem_line_becomes_a_problem_with_its_place() {
        let answer = "I looked.\n\nPROBLEM src/a.rs:12 | It crashes\n\
            - `PROBLEM C:\\app\\b.rs:3-9 | It hangs`\nPROBLEM c.md | Wrong name\n\
            PROBLEM - | No test covers it";
        assert_eq!(
            problems(answer),
            [
                (
                    "It crashes".to_owned(),
                    Some(("src/a.rs".to_owned(), Some(12)))
                ),
                (
                    "It hangs".to_owned(),
                    Some(("C:\\app\\b.rs".to_owned(), Some(3)))
                ),
                ("Wrong name".to_owned(), Some(("c.md".to_owned(), None))),
                ("No test covers it".to_owned(), None),
            ]
        );
    }

    #[test]
    fn only_the_agreed_line_means_nothing_to_fix() {
        assert!(matches!(
            read_findings("All good.\n**NOTHING TO FIX**"),
            Findings::Nothing
        ));
        assert!(matches!(
            read_findings("I ran out of time."),
            Findings::Unreadable
        ));
    }
}
