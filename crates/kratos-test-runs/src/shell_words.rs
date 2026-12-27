use crate::here_text::without_here_text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Joined {
    First,
    AfterSuccess,
    AfterAnything,
    AfterFailure,
    ReadsOutputOf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ending {
    WaitedFor,
    LeftInBackground,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub joined: Joined,
    pub ending: Ending,
    pub words: Vec<String>,
}

pub(crate) fn steps(command: &str) -> Vec<Step> {
    let mut reader = Reader::default();
    let command = without_here_text(command);
    let mut rest = command.chars().peekable();
    while let Some(letter) = rest.next() {
        if let Place::InsideQuotes(quote) = reader.place {
            match rest.next_if(|next| (quote, letter, *next) == ('"', '\\', '"')) {
                Some(escaped_quote) => reader.word.push(escaped_quote),
                None => reader.read_quoted(letter),
            }
            continue;
        }
        match separator(letter, rest.peek().copied(), &reader.word) {
            Some(Separator::Single(joined)) if letter == '&' => {
                reader.end_step(Ending::LeftInBackground, joined);
            }
            Some(Separator::Single(joined)) => reader.end_step(Ending::WaitedFor, joined),
            Some(Separator::Double(joined)) => {
                rest.next();
                reader.end_step(Ending::WaitedFor, joined);
            }
            None => reader.read(letter),
        }
    }
    reader.finish()
}

pub(crate) fn written_out<'a>(steps: impl Iterator<Item = &'a Step>) -> String {
    let mut text = String::new();
    let mut previous = Ending::WaitedFor;
    for step in steps {
        if !text.is_empty() {
            text.push_str(match (previous, step.joined) {
                (Ending::LeftInBackground, _) => " ",
                (_, Joined::First | Joined::AfterAnything) => "; ",
                (_, Joined::AfterSuccess) => " && ",
                (_, Joined::AfterFailure) => " || ",
                (_, Joined::ReadsOutputOf) => " | ",
            });
        }
        let words: Vec<String> = step.words.iter().map(|word| quoted(word)).collect();
        text.push_str(&words.join(" "));
        if step.ending == Ending::LeftInBackground {
            text.push_str(" &");
        }
        previous = step.ending;
    }
    text
}

fn quoted(word: &str) -> String {
    let is_plain = !word.is_empty() && !word.contains([' ', '\t', '\n', ';', '|', '"', '\'']);
    if is_plain {
        word.to_owned()
    } else if word.contains('"') {
        format!("'{word}'")
    } else {
        format!("\"{word}\"")
    }
}

enum Separator {
    Single(Joined),
    Double(Joined),
}

fn separator(letter: char, next: Option<char>, word: &str) -> Option<Separator> {
    match (letter, next) {
        ('&', Some('&')) => Some(Separator::Double(Joined::AfterSuccess)),
        ('|', Some('|')) => Some(Separator::Double(Joined::AfterFailure)),
        ('|', _) => Some(Separator::Single(Joined::ReadsOutputOf)),
        ('&', Some('>')) => None,
        ('&', _) if word.ends_with('>') => None,
        ('&' | ';' | '\n', _) => Some(Separator::Single(Joined::AfterAnything)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    BetweenWords,
    InWord,
    InsideQuotes(char),
}

struct Reader {
    steps: Vec<Step>,
    words: Vec<String>,
    word: String,
    place: Place,
    joined: Joined,
}

impl Default for Reader {
    fn default() -> Reader {
        Reader {
            steps: Vec::new(),
            words: Vec::new(),
            word: String::new(),
            place: Place::BetweenWords,
            joined: Joined::First,
        }
    }
}

impl Reader {
    fn read(&mut self, letter: char) {
        match letter {
            '\'' | '"' => self.place = Place::InsideQuotes(letter),
            letter if letter.is_whitespace() => self.end_word(),
            letter => {
                self.word.push(letter);
                self.place = Place::InWord;
            }
        }
    }

    fn read_quoted(&mut self, letter: char) {
        if self.place == Place::InsideQuotes(letter) {
            self.place = Place::InWord;
        } else {
            self.word.push(letter);
        }
    }

    fn end_word(&mut self) {
        if self.place != Place::BetweenWords {
            self.words.push(std::mem::take(&mut self.word));
            self.place = Place::BetweenWords;
        }
    }

    fn end_step(&mut self, ending: Ending, next: Joined) {
        self.end_word();
        if !self.words.is_empty() {
            self.steps.push(Step {
                joined: self.joined,
                ending,
                words: std::mem::take(&mut self.words),
            });
            self.joined = next;
        }
    }

    fn finish(mut self) -> Vec<Step> {
        self.end_step(Ending::WaitedFor, Joined::AfterAnything);
        self.steps
    }
}
