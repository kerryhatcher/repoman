//! Unified diff parser.
//!
//! [`parse`] turns the text of a git-style unified diff into files, hunks and
//! numbered lines. It never fails: input it cannot place is dropped before the
//! first file or while a file's header is being read, and kept as
//! [`LineKind::Meta`] once a hunk is open.

/// A parsed diff: one entry per `diff --git` section.
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub files: Vec<FileDiff>,
}

/// How a file changed.
#[derive(Debug, Clone, PartialEq)]
pub enum FileStatus {
    Added,
    Deleted,
    Modified,
    Renamed,
    Binary,
}

/// The changes to one file.
#[derive(Debug, Clone, PartialEq)]
pub struct FileDiff {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub status: FileStatus,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    /// The new path, or the old path when the file was deleted.
    pub fn display_path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("")
    }

    fn count(&self, kind: LineKind) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == kind)
            .count()
    }

    /// Number of added lines.
    pub fn additions(&self) -> usize {
        self.count(LineKind::Added)
    }

    /// Number of removed lines.
    pub fn deletions(&self) -> usize {
        self.count(LineKind::Removed)
    }

    /// Total number of lines across all hunks, of every kind.
    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|h| h.lines.len()).sum()
    }
}

/// One `@@ ... @@` section.
#[derive(Debug, Clone, PartialEq)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// What a diff line is.
#[derive(Debug, Clone, PartialEq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    NoNewline,
    Meta,
}

/// One line of a hunk. `text` has the leading `+`, `-` or space removed.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

/// Parses `raw` into a [`Diff`]. Never fails.
pub fn parse(raw: &str) -> Diff {
    let mut files: Vec<FileDiff> = Vec::new();
    // Next line numbers inside the open hunk; `None` when its header was unreadable.
    let mut old_next: Option<u32> = None;
    let mut new_next: Option<u32> = None;

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let (old, new) = split_git_paths(rest);
            files.push(FileDiff {
                old_path: old,
                new_path: new,
                status: FileStatus::Modified,
                hunks: Vec::new(),
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };

        if line.starts_with("@@") {
            let (o, n) = parse_hunk_start(line).unzip();
            old_next = o;
            new_next = n;
            file.hunks.push(Hunk {
                header: line.to_string(),
                lines: Vec::new(),
            });
        } else if let Some(hunk) = file.hunks.last_mut() {
            hunk.lines
                .push(body_line(line, &mut old_next, &mut new_next));
        } else {
            apply_header_line(file, line);
        }
    }
    Diff { files }
}

/// Classifies a line inside an open hunk and advances the line counters.
fn body_line(line: &str, old_next: &mut Option<u32>, new_next: &mut Option<u32>) -> DiffLine {
    let (kind, text) = match line.chars().next() {
        Some('+') => (LineKind::Added, &line[1..]),
        Some('-') => (LineKind::Removed, &line[1..]),
        Some(' ') => (LineKind::Context, &line[1..]),
        // Some tools strip the lone space from empty context lines.
        None => (LineKind::Context, ""),
        Some('\\') => (LineKind::NoNewline, line),
        Some(_) => (LineKind::Meta, line),
    };
    let (old_line, new_line) = match kind {
        LineKind::Context => (take_next(old_next), take_next(new_next)),
        LineKind::Removed => (take_next(old_next), None),
        LineKind::Added => (None, take_next(new_next)),
        LineKind::NoNewline | LineKind::Meta => (None, None),
    };
    DiffLine {
        kind,
        old_line,
        new_line,
        text: text.to_string(),
    }
}

fn take_next(next: &mut Option<u32>) -> Option<u32> {
    let current = *next;
    *next = current.map(|n| n.saturating_add(1));
    current
}

/// Applies one line of a file's header section (before its first hunk).
fn apply_header_line(file: &mut FileDiff, line: &str) {
    if let Some(p) = line.strip_prefix("--- ") {
        file.old_path = header_path(p);
        if file.old_path.is_none() && file.status == FileStatus::Modified {
            file.status = FileStatus::Added;
        }
    } else if let Some(p) = line.strip_prefix("+++ ") {
        file.new_path = header_path(p);
        if file.new_path.is_none() && file.status == FileStatus::Modified {
            file.status = FileStatus::Deleted;
        }
    } else if let Some(p) = line.strip_prefix("rename from ") {
        file.old_path = Some(p.to_string());
        file.status = FileStatus::Renamed;
    } else if let Some(p) = line.strip_prefix("rename to ") {
        file.new_path = Some(p.to_string());
        file.status = FileStatus::Renamed;
    } else if line.starts_with("new file mode") {
        file.status = FileStatus::Added;
    } else if line.starts_with("deleted file mode") {
        file.status = FileStatus::Deleted;
    } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
        file.status = FileStatus::Binary;
    }
}

/// Reads the path from a `---` or `+++` line. `/dev/null` means no path.
fn header_path(p: &str) -> Option<String> {
    // Some producers append a tab and a timestamp.
    let p = p.split('\t').next().unwrap_or(p);
    if p == "/dev/null" {
        return None;
    }
    let p = p
        .strip_prefix("a/")
        .or_else(|| p.strip_prefix("b/"))
        .unwrap_or(p);
    Some(p.to_string())
}

/// Splits the `a/X b/Y` part of a `diff --git` line.
fn split_git_paths(rest: &str) -> (Option<String>, Option<String>) {
    match rest.split_once(" b/") {
        Some((old, new)) => (
            Some(old.strip_prefix("a/").unwrap_or(old).to_string()),
            Some(new.to_string()),
        ),
        None => (None, None),
    }
}

/// Reads the two start lines from `@@ -a[,b] +c[,d] @@`.
fn parse_hunk_start(header: &str) -> Option<(u32, u32)> {
    let body = header.strip_prefix("@@ -")?;
    let (ranges, _) = body.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let start = |s: &str| s.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modified_file_numbers_lines_from_hunk_header() {
        let d = parse(
            "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,3 @@ fn x()\n ctx\n-old\n+new\n ctx2\n",
        );
        let f = &d.files[0];
        assert_eq!(
            (f.status.clone(), f.display_path()),
            (FileStatus::Modified, "src/a.rs")
        );
        let l = &f.hunks[0].lines;
        assert_eq!((l[0].old_line, l[0].new_line), (Some(10), Some(10)));
        assert_eq!(
            (l[1].kind.clone(), l[1].old_line, l[1].new_line),
            (LineKind::Removed, Some(11), None)
        );
        assert_eq!(
            (
                l[2].kind.clone(),
                l[2].old_line,
                l[2].new_line,
                l[2].text.as_str()
            ),
            (LineKind::Added, None, Some(11), "new")
        );
        assert_eq!((f.additions(), f.deletions()), (1, 1));
        assert_eq!(f.line_count(), 4);
    }

    #[test]
    fn new_deleted_renamed_and_binary_files() {
        let d = parse(concat!(
            "diff --git a/n.txt b/n.txt\nnew file mode 100644\nindex 0..1\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,1 @@\n+hi\n",
            "diff --git a/d.txt b/d.txt\ndeleted file mode 100644\nindex 1..0\n--- a/d.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-bye\n",
            "diff --git a/a b/b\nsimilarity index 100%\nrename from a\nrename to b\n",
            "diff --git a/img.png b/img.png\nindex 1..2 100644\nBinary files a/img.png and b/img.png differ\n",
        ));
        assert_eq!(d.files.len(), 4);
        let n = &d.files[0];
        assert_eq!(
            (n.status.clone(), n.old_path.clone(), n.new_path.as_deref()),
            (FileStatus::Added, None, Some("n.txt"))
        );
        let x = &d.files[1];
        assert_eq!(
            (x.status.clone(), x.old_path.as_deref(), x.new_path.clone()),
            (FileStatus::Deleted, Some("d.txt"), None)
        );
        assert_eq!(x.display_path(), "d.txt");
        let r = &d.files[2];
        assert_eq!(
            (
                r.status.clone(),
                r.old_path.as_deref(),
                r.new_path.as_deref(),
                r.hunks.len()
            ),
            (FileStatus::Renamed, Some("a"), Some("b"), 0)
        );
        let b = &d.files[3];
        assert_eq!(
            (b.status.clone(), b.hunks.len(), b.display_path()),
            (FileStatus::Binary, 0, "img.png")
        );
    }

    #[test]
    fn no_newline_marker_is_its_own_kind() {
        let d = parse(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,1 +1,1 @@\n-x\n\\ No newline at end of file\n+y\n\\ No newline at end of file\n",
        );
        let l = &d.files[0].hunks[0].lines;
        assert_eq!(l[1].kind, LineKind::NoNewline);
        assert_eq!((l[1].old_line, l[1].new_line), (None, None));
        assert_eq!(l[3].kind, LineKind::NoNewline);
        assert_eq!((d.files[0].additions(), d.files[0].deletions()), (1, 1));
    }

    #[test]
    fn multiple_files_and_hunks() {
        let d = parse(concat!(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-1\n+2\n",
            "diff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n@@ -20,2 +20,2 @@\n d\n-e\n+f\n",
        ));
        assert_eq!(d.files.len(), 2);
        assert_eq!(d.files[1].hunks.len(), 2);
        assert_eq!(d.files[1].hunks[1].lines[0].old_line, Some(20));
        assert_eq!(d.files[0].hunks[0].lines[0].old_line, Some(1));
    }

    #[test]
    fn empty_and_garbage_input_do_not_panic() {
        assert!(parse("").files.is_empty());
        let _ = parse("@@ nonsense\n+x\n");
        let _ = parse("diff --git\n@@ -a +b @@\n+x\n-y\n");
    }
}
