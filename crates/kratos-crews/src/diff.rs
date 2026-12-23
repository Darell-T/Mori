#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub added: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub files: Vec<DiffFile>,
}

impl Diff {
    pub fn parse(text: &str) -> Diff {
        let mut walker = Walker::default();
        for line in text.lines() {
            walker.feed(line);
        }
        walker.finish()
    }
}

#[derive(Default)]
enum WalkState {
    #[default]
    Outside,
    File(DiffFile),
    Hunk {
        file: DiffFile,
        hunk: Hunk,
    },
}

#[derive(Default)]
struct Walker {
    files: Vec<DiffFile>,
    state: WalkState,
}

struct Hunk {
    old_left: u32,
    new_left: u32,
}

impl Walker {
    fn feed(&mut self, line: &str) {
        self.state = match std::mem::take(&mut self.state) {
            WalkState::Hunk { file, hunk } => feed_hunk_line(file, hunk, line),
            WalkState::Outside => self.feed_outside(None, line),
            WalkState::File(file) => self.feed_outside(Some(file), line),
        };
    }

    fn feed_outside(&mut self, open: Option<DiffFile>, line: &str) -> WalkState {
        if line.starts_with("diff ") {
            self.files.extend(open);
            return WalkState::Outside;
        }
        if let Some(header) = line.strip_prefix("+++ ") {
            self.files.extend(open);
            return match diff_path(header) {
                Some(path) => WalkState::File(DiffFile {
                    path,
                    added: Vec::new(),
                }),
                None => WalkState::Outside,
            };
        }
        match open {
            Some(file) => match Hunk::open(line) {
                Some(hunk) => WalkState::Hunk { file, hunk },
                None => WalkState::File(file),
            },
            None => WalkState::Outside,
        }
    }

    fn finish(mut self) -> Diff {
        match self.state {
            WalkState::Outside => {}
            WalkState::File(file) | WalkState::Hunk { file, .. } => self.files.push(file),
        }
        Diff { files: self.files }
    }
}

fn feed_hunk_line(mut file: DiffFile, mut hunk: Hunk, line: &str) -> WalkState {
    match line.as_bytes().first() {
        Some(b'+') => {
            hunk.add();
            file.added.push(line[1..].to_owned());
        }
        Some(b'-') => hunk.remove(),
        Some(b' ') | None => hunk.context(),
        Some(_) => return WalkState::Hunk { file, hunk },
    }
    if hunk.is_finished() {
        return WalkState::File(file);
    }
    WalkState::Hunk { file, hunk }
}

impl Hunk {
    fn open(line: &str) -> Option<Hunk> {
        let spec = line.strip_prefix("@@ -")?;
        let (old, rest) = spec.split_once(" +")?;
        let (new, _) = rest.split_once(" @@")?;
        Some(Hunk {
            old_left: line_count(old)?,
            new_left: line_count(new)?,
        })
    }

    fn is_finished(&self) -> bool {
        self.old_left == 0 && self.new_left == 0
    }

    fn add(&mut self) {
        self.new_left = self.new_left.saturating_sub(1);
    }

    fn remove(&mut self) {
        self.old_left = self.old_left.saturating_sub(1);
    }

    fn context(&mut self) {
        self.remove();
        self.add();
    }
}

fn line_count(span: &str) -> Option<u32> {
    match span.split_once(',') {
        Some((_, count)) => count.parse().ok(),
        None => span.parse::<u32>().ok().map(|_| 1),
    }
}

fn diff_path(header: &str) -> Option<String> {
    let raw = header.strip_suffix('\t').unwrap_or(header);
    if raw == "/dev/null" {
        return None;
    }
    let path = match raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        Some(quoted) => unquote(quoted),
        None => raw.to_owned(),
    };
    let without_prefix = path.strip_prefix("b/").map(str::to_owned);
    Some(without_prefix.unwrap_or(path))
}

fn unquote(quoted: &str) -> String {
    let mut bytes: Vec<u8> = Vec::with_capacity(quoted.len());
    let mut rest = quoted.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let Some((&escape, tail)) = rest.split_first() else {
            bytes.push(b'\\');
            break;
        };
        rest = tail;
        match escape {
            b'0'..=b'3' if rest.len() >= 2 => {
                let digits = [escape, rest[0], rest[1]];
                match std::str::from_utf8(&digits)
                    .ok()
                    .and_then(|text| u8::from_str_radix(text, 8).ok())
                {
                    Some(value) => {
                        bytes.push(value);
                        rest = &rest[2..];
                    }
                    None => bytes.extend([b'\\', escape]),
                }
            }
            b'a' => bytes.push(0x07),
            b'b' => bytes.push(0x08),
            b't' => bytes.push(b'\t'),
            b'n' => bytes.push(b'\n'),
            b'v' => bytes.push(0x0b),
            b'f' => bytes.push(0x0c),
            b'r' => bytes.push(b'\r'),
            other => bytes.push(other),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
