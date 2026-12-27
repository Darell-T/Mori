const POWERSHELL_BLOCKS: [(&str, &str); 3] = [("@'", "'@"), ("@\"", "\"@"), ("@\\\"", "\\\"@")];

enum BlockEnd {
    LineStartsWith(&'static str),
    LineIs(String),
}

pub(crate) fn without_here_text(command: &str) -> String {
    let mut kept = Vec::new();
    let mut inside: Option<BlockEnd> = None;
    for line in command.split('\n') {
        match &inside {
            Some(BlockEnd::LineStartsWith(mark)) if line.starts_with(mark) => {
                kept.push(line);
                inside = block_opened_by(line);
            }
            Some(BlockEnd::LineIs(mark)) if line.trim() == mark => inside = None,
            Some(_) => {}
            None => {
                kept.push(line);
                inside = block_opened_by(line);
            }
        }
    }
    kept.join("\n")
}

fn block_opened_by(line: &str) -> Option<BlockEnd> {
    let line = line.trim_end();
    let powershell = POWERSHELL_BLOCKS
        .iter()
        .rfind(|(start, _)| line.ends_with(start));
    match powershell {
        Some((_, end)) => Some(BlockEnd::LineStartsWith(end)),
        None => shell_mark(line).map(BlockEnd::LineIs),
    }
}

fn shell_mark(line: &str) -> Option<String> {
    let (_, after) = line.split_once("<<")?;
    let mark: String = after
        .trim_start_matches(['-', ' ', '\'', '"', '\\'])
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    let is_block = !after.starts_with('<') && !mark.is_empty();
    is_block.then_some(mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_of_a_block_is_left_out_and_the_commands_stay() {
        assert_eq!(
            without_here_text(
                "@'\nit's; cargo test\n'@ | Set-Content a.py; @\"\nb\n\"@ | Out-File b\nls"
            ),
            "@'\n'@ | Set-Content a.py; @\"\n\"@ | Out-File b\nls"
        );
        assert_eq!(
            without_here_text("cat > a.py <<'EOF'\nit's; cargo test\nEOF\nls"),
            "cat > a.py <<'EOF'\nls"
        );
        assert_eq!(without_here_text("grep x <<< y\nls"), "grep x <<< y\nls");
    }
}
