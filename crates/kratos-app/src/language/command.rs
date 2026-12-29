use super::{Read, Reader, Token};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Position {
    Command,
    Argument,
    Assignment,
}

const OPERATORS: &[&str] = &[
    "2>&1", "1>&2", "2>>", "2>", "&&", "||", ">>", "<<", "|", "&", ";", ">", "<", "(", ")",
];

impl Reader<'_> {
    pub(super) fn command(&mut self, start: usize) -> Read {
        let first = self.first(start);
        let rest = self.rest(start);
        if first.is_whitespace() {
            if first == '\n' || self.position == Position::Assignment {
                self.position = Position::Command;
            }
            return (start + first.len_utf8(), None);
        }
        if first == '#'
            && self.line[..start]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace)
        {
            let length = rest.find('\n').unwrap_or(rest.len());
            return (start + length, Some(Token::Comment));
        }
        if let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op)) {
            self.position = if op.contains(['>', '<', ')']) {
                Position::Argument
            } else {
                Position::Command
            };
            return (start + op.len(), Some(Token::Operator));
        }
        self.command_part(start, first)
    }

    fn command_part(&mut self, start: usize, first: char) -> Read {
        if self.language.quotes.contains(first) {
            self.consume_command();
            return (self.quoted(start, first), Some(Token::String));
        }
        if let Some(end) = self.variable(start, first) {
            self.consume_command();
            return (end, Some(Token::Constant));
        }
        if first == '=' {
            return (start + 1, Some(Token::Operator));
        }
        let end = self.end_while(start + first.len_utf8(), |c| {
            !c.is_whitespace() && !"|&;><()=\"'`$%".contains(c)
        });
        let word = &self.line[start..end];
        let token = self.command_word(word, self.rest(end).starts_with('='));
        (end, token)
    }

    fn variable(&self, start: usize, first: char) -> Option<usize> {
        let name = |c: char| c.is_alphanumeric() || c == '_';
        match first {
            '$' if self.rest(start + 1).starts_with('{') => {
                let end =
                    self.end_while(start + 2, |c| !matches!(c, '}' | '$') && !c.is_whitespace());
                self.rest(end).starts_with('}').then_some(end + 1)
            }
            '$' => {
                let end = self.end_while(start + 1, |c| name(c) || c == ':');
                (end > start + 1).then_some(end)
            }
            '%' => {
                let end = self.end_while(start + 1, name);
                self.rest(end).starts_with('%').then_some(end + 1)
            }
            _ => None,
        }
    }

    fn consume_command(&mut self) {
        if self.position == Position::Command {
            self.position = Position::Argument;
        }
    }

    fn command_word(&mut self, word: &str, before_equals: bool) -> Option<Token> {
        if word.parse::<f64>().is_ok_and(f64::is_finite) {
            return Some(Token::Number);
        }
        if word.starts_with('-') && word.len() > 1 {
            return Some(Token::Property);
        }
        if self.position != Position::Command || word == "$" {
            return None;
        }
        if before_equals && word.chars().all(|c| c.is_alphanumeric() || c == '_') {
            self.position = Position::Assignment;
            return Some(Token::Constant);
        }
        Some(self.program(word))
    }

    fn program(&mut self, word: &str) -> Token {
        if !matches!(
            word,
            "sudo" | "env" | "if" | "then" | "else" | "do" | "while"
        ) {
            self.position = Position::Argument;
        }
        let keyword = self
            .language
            .keywords
            .iter()
            .any(|key| key.eq_ignore_ascii_case(word));
        if keyword {
            Token::Keyword
        } else {
            Token::Function
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Token::*;
    use crate::language::{Token, highlight_command};

    fn kinds(text: &str) -> Vec<(&str, Token)> {
        highlight_command(text)
            .into_iter()
            .map(|(range, kind)| (&text[range], kind))
            .collect()
    }

    #[test]
    fn assignments_wrappers_and_operators_leave_room_for_the_next_command() {
        assert_eq!(
            kinds(
                "$ sudo env FOO=bar B='a b' cargo test --jobs=4 2>&1 | head -n 1 && (cd src; ls) || exit"
            ),
            [
                ("sudo", Function),
                ("env", Function),
                ("FOO", Constant),
                ("=", Operator),
                ("B", Constant),
                ("=", Operator),
                ("'a b'", String),
                ("cargo", Function),
                ("--jobs", Property),
                ("=", Operator),
                ("4", Number),
                ("2>&1", Operator),
                ("|", Operator),
                ("head", Function),
                ("-n", Property),
                ("1", Number),
                ("&&", Operator),
                ("(", Operator),
                ("cd", Keyword),
                (";", Operator),
                ("ls", Function),
                (")", Operator),
                ("||", Operator),
                ("exit", Keyword),
            ]
        );
    }

    #[test]
    fn powershell_and_shell_keep_paths_plain_and_comments_on_one_line() {
        let text = "Get-ChildItem -Path $env:HOME -Force # yes\r\nSet-Location C:\\src\ncat ./a#b $x ${dir} %TEMP% < in >> out";
        assert_eq!(
            kinds(text),
            [
                ("Get-ChildItem", Keyword),
                ("-Path", Property),
                ("$env:HOME", Constant),
                ("-Force", Property),
                ("# yes\r", Comment),
                ("Set-Location", Keyword),
                ("cat", Function),
                ("$x", Constant),
                ("${dir}", Constant),
                ("%TEMP%", Constant),
                ("<", Operator),
                (">>", Operator),
            ]
        );
    }

    #[test]
    fn unicode_quotes_and_incomplete_input_keep_valid_byte_ranges() {
        let text = "\u{03bb} ./\u{6587} \"# | \u{1f642}\" `date` 'unfinished";
        assert_eq!(
            kinds(text),
            [
                ("\u{03bb}", Function),
                ("\"# | \u{1f642}\"", String),
                ("`date`", String),
                ("'unfinished", String),
            ]
        );
        let odd = "%$${\u{1f642}|\u{e9}\u{2003}&&\0>\"\\";
        for (end, _) in odd.char_indices() {
            let mut last = 0;
            for (range, _) in highlight_command(&odd[..end]) {
                assert!(range.start >= last && !range.is_empty());
                last = range.end;
                assert!(odd.get(range).is_some());
            }
        }
    }
}
