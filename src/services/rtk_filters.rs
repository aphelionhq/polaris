use crate::services::rtk_constants as caps;
use serde_json::Value;
use std::collections::HashMap;

pub fn smart_truncate(input: &str) -> String {
    truncate(input, false)
}

pub fn read_numbered(input: &str) -> String {
    truncate(input, true)
}

pub fn git_diff(diff: &str, max_lines: usize) -> String {
    let mut result = Vec::new();
    let mut file = "";
    let (mut added, mut removed, mut shown, mut skipped) = (0, 0, 0, 0);
    let (mut in_hunk, mut truncated) = (false, false);
    for line in diff.split('\n') {
        if line.starts_with("diff --git") {
            if skipped > 0 {
                result.push(format!("  ... ({skipped} lines truncated)"));
                truncated = true;
                skipped = 0;
            }
            if !file.is_empty() && (added > 0 || removed > 0) {
                result.push(format!("  +{added} -{removed}"));
            }
            file = line.split_once(" b/").map_or("unknown", |(_, name)| name);
            result.push(format!("\n{file}"));
            (added, removed, shown) = (0, 0, 0);
            in_hunk = false;
        } else if line.starts_with("@@") {
            if skipped > 0 {
                result.push(format!("  ... ({skipped} lines truncated)"));
                truncated = true;
                skipped = 0;
            }
            in_hunk = true;
            shown = 0;
            result.push(format!("  {line}"));
        } else if in_hunk {
            if (line.starts_with('+') && !line.starts_with("+++"))
                || (line.starts_with('-') && !line.starts_with("---"))
            {
                if line.starts_with('+') {
                    added += 1;
                } else {
                    removed += 1;
                }
                if shown < caps::GIT_DIFF_HUNK_MAX_LINES {
                    result.push(format!("  {line}"));
                    shown += 1;
                } else {
                    skipped += 1;
                }
            } else if shown > 0 && shown < caps::GIT_DIFF_HUNK_MAX_LINES && !line.starts_with('\\') {
                result.push(format!("  {line}"));
                shown += 1;
            }
        }
        if result.len() >= max_lines {
            result.push("\n... (more changes truncated)".into());
            truncated = true;
            break;
        }
    }
    if skipped > 0 {
        result.push(format!("  ... ({skipped} lines truncated)"));
        truncated = true;
    }
    if !file.is_empty() && (added > 0 || removed > 0) {
        result.push(format!("  +{added} -{removed}"));
    }
    if truncated {
        result.push("[full diff: rtk git diff --no-compact]".into());
    }
    result.join("\n")
}

pub fn search_list(input: &str) -> String {
    let mut lines = input.split('\n');
    let header = lines.next().unwrap_or("");
    let paths: Vec<_> = lines
        .filter_map(|line| line.trim().strip_prefix("- "))
        .collect();
    if paths.is_empty() {
        return input.into();
    }
    let mut directories = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for path in &paths {
        let (dir, name) = match path.rfind('/') {
            Some(i) => (if i == 0 { "/" } else { &path[..i] }, &path[i + 1..]),
            None => (".", *path),
        };
        directories.entry(dir).or_default().push(name);
    }
    let mut out = format!(
        "{header}\n{} files in {} dirs:\n\n",
        paths.len(),
        directories.len()
    );
    for (dir, names) in directories.iter().take(caps::SEARCH_LIST_TOTAL_DIR_MAX) {
        out.push_str(&format!("{dir}/ ({}):\n", names.len()));
        for name in names.iter().take(caps::SEARCH_LIST_PER_DIR_MAX) {
            out.push_str(&format!("  {name}\n"));
        }
        if names.len() > caps::SEARCH_LIST_PER_DIR_MAX {
            out.push_str(&format!("  +{}\n", names.len() - caps::SEARCH_LIST_PER_DIR_MAX));
        }
        out.push('\n');
    }
    if directories.len() > caps::SEARCH_LIST_TOTAL_DIR_MAX {
        out.push_str(&format!("+{} more dirs\n", directories.len() - caps::SEARCH_LIST_TOTAL_DIR_MAX));
    }
    out.trim_end_matches('\n').to_owned()
}

pub fn grep(input: &str) -> String {
    let mut files = std::collections::BTreeMap::<&str, Vec<(&str, &str)>>::new();
    let mut total = 0;
    for line in input.split('\n') {
        let mut fields = line.splitn(3, ':');
        let (Some(file), Some(number), Some(content)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        total += 1;
        files.entry(file).or_default().push((number, content));
    }
    if total == 0 {
        return input.into();
    }
    let mut out = format!("{total} matches in {}F:\n\n", files.len());
    for (file, matches) in files {
        out.push_str(&format!("[file] {file} ({}):\n", matches.len()));
        for (number, content) in matches.iter().take(caps::GREP_PER_FILE_MAX) {
            out.push_str(&format!("  {number:>4}: {}\n", content.trim()));
        }
        if matches.len() > caps::GREP_PER_FILE_MAX {
            out.push_str(&format!("  +{}\n", matches.len() - caps::GREP_PER_FILE_MAX));
        }
        out.push('\n');
    }
    out
}

pub fn find(input: &str) -> String {
    let lines: Vec<_> = input
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return input.into();
    }
    let mut directories = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for path in &lines {
        let (directory, name) = match path.rfind(['/', '\\']) {
            Some(index) => (
                if index == 0 { "/" } else { &path[..index] },
                &path[index + 1..],
            ),
            None => (".", *path),
        };
        directories.entry(directory).or_default().push(name);
    }
    let mut out = format!("{} files in {} dirs:\n\n", lines.len(), directories.len());
    for (dir, files) in directories.iter().take(caps::FIND_TOTAL_DIR_MAX) {
        out.push_str(&format!("{}/  ({})\n", dir.replace('\\', "/"), files.len()));
        for file in files.iter().take(caps::FIND_PER_DIR_MAX) {
            out.push_str(&format!("  {file}\n"));
        }
        if files.len() > caps::FIND_PER_DIR_MAX {
            out.push_str(&format!("  +{}\n", files.len() - caps::FIND_PER_DIR_MAX));
        }
    }
    if directories.len() > caps::FIND_TOTAL_DIR_MAX {
        out.push_str(&format!("\n+{} more dirs\n", directories.len() - caps::FIND_TOTAL_DIR_MAX));
    }
    out
}

pub fn git_status(input: &str) -> String {
    let lines: Vec<&str> = input.split('\n').collect();
    if lines.is_empty() || (lines.len() == 1 && lines[0].trim().is_empty()) {
        return "Clean working tree".into();
    }
    let mut branch = "";
    let mut staged = Vec::new();
    let mut modified = Vec::new();
    let mut untracked = Vec::new();
    let mut conflict_files = Vec::new();
    let mut in_untracked_section = false;

    for raw in lines {
        if raw.trim().is_empty() {
            in_untracked_section = false;
            continue;
        }
        if let Some(value) = raw.strip_prefix("On branch ") {
            branch = value.split_whitespace().next().unwrap_or("");
            continue;
        }
        if let Some(value) = raw.strip_prefix("##") {
            branch = value.trim_start();
            continue;
        }
        if raw.starts_with("Untracked files:") {
            in_untracked_section = true;
            continue;
        }
        if in_untracked_section {
            let path = raw.trim();
            if !path.starts_with('(') {
                untracked.push(path);
            }
            continue;
        }
        let bytes = raw.as_bytes();
        if bytes.len() >= 3
            && bytes[2] == b' '
            && b" MADRCU?!".contains(&bytes[0])
            && b" MADRCU?!".contains(&bytes[1])
        {
            let file = &raw[3..];
            if &bytes[..2] == b"??" {
                untracked.push(file);
                continue;
            }
            if b"MADRC".contains(&bytes[0]) {
                staged.push(file);
            } else if bytes[0] == b'U' {
                conflict_files.push(file);
            }
            if b"MD".contains(&bytes[1]) {
                modified.push(file);
            }
            continue;
        }
        if let Some((kind_raw, rest)) = raw.trim_start().split_once(':')
            && rest.starts_with(char::is_whitespace)
        {
            let path = rest.trim();
            if path.is_empty() {
                continue;
            }
            match kind_raw {
                "both modified" => conflict_files.push(path),
                "modified" | "deleted" => modified.push(path),
                "new file" | "renamed" => staged.push(path),
                _ => {}
            }
        }
    }

    // Nothing parsed as status, no branch, and no clean marker -> return untouched (#5957).
    let has_clean_marker = input.to_ascii_lowercase().contains("nothing to commit");
    if staged.is_empty()
        && modified.is_empty()
        && untracked.is_empty()
        && conflict_files.is_empty()
        && branch.is_empty()
        && !has_clean_marker
    {
        return input.to_owned();
    }

    let mut out = Vec::new();
    if !branch.is_empty() {
        out.push(format!("* {branch}"));
    }
    for (prefix, files) in [
        ("+ Staged", &staged),
        ("~ Modified", &modified),
        ("? Untracked", &untracked),
        ("conflicts", &conflict_files),
    ] {
        if !files.is_empty() {
            out.push(format!("{prefix}: {} files", files.len()));
            out.extend(files.iter().map(|f| format!("   {f}")));
        }
    }
    if staged.is_empty()
        && modified.is_empty()
        && untracked.is_empty()
        && conflict_files.is_empty()
    {
        out.push("clean — nothing to commit".into());
    }
    out.join("\n")
}

pub fn tree(input: &str) -> String {
    let mut lines = Vec::new();
    for line in input.split('\n') {
        if (line.contains("director") && line.contains("file"))
            || (line.trim().is_empty() && lines.is_empty())
        {
            continue;
        }
        lines.push(line);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn truncate(input: &str, numbered: bool) -> String {
    let lines: Vec<_> = input.split('\n').collect();
    if lines.len() < caps::SMART_TRUNCATE_MIN_LINES {
        return input.to_owned();
    }
    let suffix = if numbered { " (file continues)" } else { "" };
    let mut result = lines[..caps::SMART_TRUNCATE_HEAD].join("\n");
    result.push_str(&format!(
        "\n... +{} lines truncated{}\n",
        lines.len() - caps::SMART_TRUNCATE_HEAD - caps::SMART_TRUNCATE_TAIL,
        suffix
    ));
    result.push_str(&lines[lines.len() - caps::SMART_TRUNCATE_TAIL..].join("\n"));
    result
}

pub fn dedup_log(input: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut previous: Option<&str> = None;
    let mut count = 0usize;
    let mut blank_streak = 0usize;
    fn flush(out: &mut Vec<String>, previous: Option<&str>, count: usize) {
        if previous.is_some() && count > 1 {
            out.push(format!("  ... ({} duplicate lines)", count - 1));
        }
    }
    for line in input.split('\n') {
        if line.trim().is_empty() {
            if blank_streak < 1 {
                out.push(line.to_owned());
            }
            blank_streak += 1;
            flush(&mut out, previous, count);
            previous = None;
            count = 0;
            continue;
        }
        blank_streak = 0;
        if previous == Some(line) {
            count += 1;
            continue;
        }
        flush(&mut out, previous, count);
        out.push(line.to_owned());
        previous = Some(line);
        count = 1;
    }
    flush(&mut out, previous, count);
    out.join("\n")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProgressKind {
    Compiling,
    Downloading,
    PipResolve,
}

impl ProgressKind {
    fn summary(self, n: usize) -> String {
        match self {
            Self::Compiling => format!("Compiled {n} packages"),
            Self::Downloading => format!("Downloaded {n} packages"),
            Self::PipResolve => format!("Resolved {n} pip requirement lines"),
        }
    }
}

fn starts_word_then_arg(lower: &str, prefix: &str) -> bool {
    lower
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with(char::is_whitespace) && !rest.trim_start().is_empty())
}

fn progress_kind(trimmed: &str) -> Option<ProgressKind> {
    let lower = trimmed.to_ascii_lowercase();
    if starts_word_then_arg(&lower, "compiling") {
        Some(ProgressKind::Compiling)
    } else if starts_word_then_arg(&lower, "downloading")
        || starts_word_then_arg(&lower, "downloaded")
        || lower
            .strip_prefix("fetching")
            .is_some_and(|r| r.starts_with(char::is_whitespace))
    {
        Some(ProgressKind::Downloading)
    } else if starts_word_then_arg(&lower, "collecting")
        || starts_word_then_arg(&lower, "using cached")
        || lower.starts_with("requirement already satisfied:")
    {
        Some(ProgressKind::PipResolve)
    } else {
        None
    }
}

pub fn build_output(input: &str) -> String {
    const DEPRECATION_KEEP: usize = 3;
    const NPM_WARN_KEEP: usize = 5;

    let mut out: Vec<String> = Vec::new();
    let mut run_kind: Option<ProgressKind> = None;
    let mut run_lines: Vec<&str> = Vec::new();
    let mut deprecations = 0usize;
    let mut deprecation_slot: Option<usize> = None;
    let mut npm_warnings = 0usize;
    let mut npm_warn_slot: Option<usize> = None;
    let mut prev_blank = false;

    let flush_run = |out: &mut Vec<String>, run_kind: &mut Option<ProgressKind>, run_lines: &mut Vec<&str>| {
        let Some(k) = run_kind.take() else {
            return;
        };
        if run_lines.len() > 1 {
            out.push(k.summary(run_lines.len()));
        } else {
            out.extend(run_lines.iter().map(|s| (*s).to_owned()));
        }
        run_lines.clear();
    };

    for line in input.split('\n') {
        let trimmed = line.trim();
        let kind = if trimmed.is_empty() {
            None
        } else {
            progress_kind(trimmed)
        };
        if let Some(k) = kind {
            if run_kind != Some(k) {
                flush_run(&mut out, &mut run_kind, &mut run_lines);
            }
            run_kind = Some(k);
            run_lines.push(line);
            prev_blank = false;
            continue;
        }
        flush_run(&mut out, &mut run_kind, &mut run_lines);

        if trimmed.is_empty() {
            if !prev_blank {
                out.push(line.to_owned());
            }
            prev_blank = true;
            continue;
        }
        prev_blank = false;

        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("npm warn deprecated") {
            deprecations += 1;
            if deprecations <= DEPRECATION_KEEP {
                out.push(line.to_owned());
            } else if deprecation_slot.is_none() {
                deprecation_slot = Some(out.len());
                out.push(String::new());
            }
            continue;
        }
        if lower.starts_with("npm warn") || lower.starts_with("yarn warn") {
            npm_warnings += 1;
            if npm_warnings <= NPM_WARN_KEEP {
                out.push(line.to_owned());
            } else if npm_warn_slot.is_none() {
                npm_warn_slot = Some(out.len());
                out.push(String::new());
            }
            continue;
        }

        out.push(line.to_owned());
    }
    flush_run(&mut out, &mut run_kind, &mut run_lines);

    if let Some(slot) = deprecation_slot {
        out[slot] = format!("... +{} more deprecated packages", deprecations - DEPRECATION_KEEP);
    }
    if let Some(slot) = npm_warn_slot {
        out[slot] = format!("... +{} more warnings", npm_warnings - NPM_WARN_KEEP);
    }

    let joined = out.join("\n");
    let trimmed = joined.trim_end_matches('\n');
    if trimmed.is_empty() {
        input.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn is_hex_sha(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn git_log(input: &str, max_lines: usize) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    let mut in_commit = false;
    let mut subject_seen = false;

    let mut push_line = |l: String| {
        if out.len() < max_lines {
            out.push(l);
        } else {
            skipped += 1;
        }
    };

    for raw in input.split('\n') {
        let line = raw.trim_end();
        let trimmed = line.trim();
        let no_graph = trimmed.trim_start_matches(['*', '|', '/', '\\', ' ']);
        if let Some(rest) = no_graph.strip_prefix("commit ")
            && is_hex_sha(rest.split_whitespace().next().unwrap_or(""))
        {
            in_commit = true;
            subject_seen = false;
            push_line(line.to_owned());
            continue;
        }
        if in_commit {
            let lower = no_graph.to_ascii_lowercase();
            if lower.starts_with("author:") || lower.starts_with("date:") {
                push_line(trimmed.to_owned());
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            if !subject_seen && line.trim_start_matches(['*', '|', '/', '\\', ' ']).len() < line.len()
                && line.contains("    ")
            {
                push_line(format!("  Subject: {trimmed}"));
                subject_seen = true;
                continue;
            }
            if trimmed
                .split_whitespace()
                .next()
                .is_some_and(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()))
                && (trimmed.contains("file changed") || trimmed.contains("files changed"))
            {
                push_line(format!("  {trimmed}"));
                continue;
            }
            if trimmed.starts_with("diff --git ") {
                push_line("  ... diff body omitted".to_owned());
                continue;
            }
            continue;
        }

        if let Some((sha, rest)) = no_graph.split_once(char::is_whitespace)
            && is_hex_sha(sha)
            && !rest.trim().is_empty()
        {
            push_line(no_graph.to_owned());
            continue;
        }
        if !trimmed.is_empty()
            && trimmed.chars().all(|c| matches!(c, '*' | '|' | '/' | '\\' | ' '))
            && trimmed.chars().any(|c| matches!(c, '*' | '|' | '/' | '\\'))
        {
            continue;
        }
        push_line(trimmed.to_owned());
    }

    if skipped > 0 {
        out.push(format!("... ({skipped} more lines)"));
    }
    let result = out.join("\n");
    if result.is_empty() || result.len() > input.len() {
        input.to_owned()
    } else {
        result
    }
}

const MONTHS: &[&str] = &[
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn human_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1}M", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1}K", bytes as f64 / 1024.0)
    } else {
        format!("{bytes}B")
    }
}

fn parse_ls_line(line: &str) -> Option<(char, u64, &str)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 8 {
        return None;
    }
    let file_type = tokens[0].chars().next()?;
    let month_idx = tokens.iter().position(|t| MONTHS.contains(t))?;
    if month_idx < 4 || month_idx + 2 >= tokens.len() {
        return None;
    }
    let day = tokens[month_idx + 1];
    if !day.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let time_or_year = tokens[month_idx + 2];
    let valid_ty = (time_or_year.len() == 4 && time_or_year.chars().all(|c| c.is_ascii_digit()))
        || (time_or_year.len() == 5 && time_or_year.as_bytes()[2] == b':');
    if !valid_ty {
        return None;
    }
    let size = tokens[..month_idx]
        .iter()
        .rev()
        .find_map(|t| t.parse::<u64>().ok())
        .unwrap_or(0);
    let ty_pos = line.find(time_or_year)?;
    let name = line[ty_pos + time_or_year.len()..].trim_start();
    if name.is_empty() {
        return None;
    }
    Some((file_type, size, name))
}

pub fn ls(input: &str) -> String {
    let mut dirs: Vec<&str> = Vec::new();
    let mut files: Vec<(&str, String)> = Vec::new();
    let mut by_ext: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();

    for line in input.split('\n') {
        if line.starts_with("total ") || line.is_empty() {
            continue;
        }
        let Some((ftype, size, name)) = parse_ls_line(line) else {
            continue;
        };
        if name == "." || name == ".." {
            continue;
        }
        if caps::LS_NOISE_DIRS.contains(&name) {
            dirs.push(name);
            continue;
        }
        if ftype == 'd' {
            dirs.push(name);
        } else if ftype == '-' || ftype == 'l' {
            let ext = name
                .rfind('.')
                .filter(|&i| i > 0)
                .map_or("no ext", |i| &name[i..]);
            *by_ext.entry(ext).or_default() += 1;
            files.push((name, human_size(size)));
        }
    }

    if dirs.is_empty() && files.is_empty() {
        return input.to_owned();
    }

    let mut out = String::new();
    for d in &dirs {
        out.push_str(d);
        out.push_str("/\n");
    }
    for (name, size) in &files {
        out.push_str(&format!("{name}  {size}\n"));
    }
    out.push_str(&format!("\nSummary: {} files, {} dirs", files.len(), dirs.len()));
    if !by_ext.is_empty() {
        let mut ext: Vec<(&str, usize)> = by_ext.into_iter().collect();
        ext.sort_by(|a, b| b.1.cmp(&a.1));
        let parts: Vec<String> = ext.iter().take(caps::LS_EXT_SUMMARY_TOP).map(|(e, c)| format!("{c} {e}")).collect();
        out.push_str(&format!(" ({}", parts.join(", ")));
        if ext.len() > caps::LS_EXT_SUMMARY_TOP {
            out.push_str(&format!(", +{} more", ext.len() - caps::LS_EXT_SUMMARY_TOP));
        }
        out.push(')');
    }
    out
}

fn is_pytest_section_banner(trimmed: &str) -> bool {
    let rest = trimmed.trim_start_matches('=');
    if rest.len() == trimmed.len() {
        return false;
    }
    let after = rest
        .strip_prefix(" FAILURES ")
        .or_else(|| rest.strip_prefix(" ERRORS "));
    let Some(tail) = after else {
        return false;
    };
    !tail.is_empty() && tail.bytes().all(|b| b == b'=')
}

pub fn pytest(input: &str) -> String {
    let clean = if input.contains('\x1b') {
        std::borrow::Cow::Owned(crate::services::rtk_index::strip_ansi_csi(input))
    } else {
        std::borrow::Cow::Borrowed(input)
    };
    let lines: Vec<&str> = clean.split('\n').collect();
    let Some(start) = lines.iter().position(|l| is_pytest_section_banner(l.trim())) else {
        return clean.into_owned();
    };
    lines[start..].join("\n").trim_end_matches('\n').to_owned()
}

const GO_TEST_ACTIONS: &[&str] = &[
    "run",
    "pause",
    "cont",
    "pass",
    "bench",
    "fail",
    "output",
    "skip",
    "start",
    "build-output",
    "build-fail",
];

fn parse_go_event(line: &str) -> Option<serde_json::Map<String, Value>> {
    // test2json may prefix the first record with a UTF-8 BOM.
    let trimmed = line.trim().trim_start_matches('\u{feff}').trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Value::Object(map) = serde_json::from_str::<Value>(trimmed).ok()? else {
        return None;
    };
    map.get("Action").and_then(Value::as_str)?;
    Some(map)
}

pub fn is_go_test_json(text: &str) -> bool {
    for raw in text.split('\n') {
        let trimmed = raw.trim().trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() || trimmed.starts_with("go: downloading ") {
            continue;
        }
        let Some(ev) = parse_go_event(trimmed) else {
            return false;
        };
        let action = ev.get("Action").and_then(Value::as_str).unwrap_or("");
        if !GO_TEST_ACTIONS.contains(&action) {
            return false;
        }
        let has_pkg = ev.get("Package").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        let has_test = ev.get("Test").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        if has_pkg || has_test || ev.contains_key("Output") || ev.contains_key("Elapsed") {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct GoPkgState {
    pass: usize,
    fail: usize,
    skip: usize,
    failed_tests: Vec<String>,
    package_output: Vec<String>,
    build_errors: Vec<String>,
    build_failed: bool,
    build_import: Option<String>,
    package_failed: bool,
}

fn compact_go_package(name: &str) -> &str {
    if name.is_empty() {
        return "unknown";
    }
    name.rsplit_once('/').map_or(name, |(_, tail)| tail)
}

pub fn go_test(input: &str) -> String {
    if !is_go_test_json(input) {
        return input.to_owned();
    }

    let mut packages: Vec<(String, GoPkgState)> = Vec::new();
    let mut pkg_index: HashMap<String, usize> = HashMap::new();
    let mut build_by_import: HashMap<String, Vec<String>> = HashMap::new();
    let mut outputs_by_test: HashMap<(String, String), Vec<String>> = HashMap::new();
    let mut residual: Vec<&str> = Vec::new();

    for raw in input.split('\n') {
        let Some(ev) = parse_go_event(raw) else {
            if !raw.trim().is_empty() {
                residual.push(raw);
            }
            continue;
        };
        let action = ev.get("Action").and_then(Value::as_str).unwrap_or("");
        if !GO_TEST_ACTIONS.contains(&action) {
            if !raw.trim().is_empty() {
                residual.push(raw);
            }
            continue;
        }
        if action == "build-output" {
            if let (Some(imp), Some(output)) = (
                ev.get("ImportPath").and_then(Value::as_str).filter(|s| !s.is_empty()),
                ev.get("Output").and_then(Value::as_str),
            ) {
                build_by_import
                    .entry(imp.to_owned())
                    .or_default()
                    .push(output.trim_end().to_owned());
            }
            continue;
        }
        if action == "build-fail" {
            continue;
        }

        let pkg_name = ev
            .get("Package")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        let idx = if let Some(&i) = pkg_index.get(pkg_name) {
            i
        } else {
            let i = packages.len();
            pkg_index.insert(pkg_name.to_owned(), i);
            packages.push((pkg_name.to_owned(), GoPkgState::default()));
            i
        };

        let test_name = ev
            .get("Test")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        match action {
            "output" => {
                let Some(output) = ev.get("Output").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(test) = test_name {
                    outputs_by_test
                        .entry((pkg_name.to_owned(), test))
                        .or_default()
                        .push(output.trim_end().to_owned());
                } else if !output.trim().is_empty() {
                    packages[idx].1.package_output.push(output.trim_end().to_owned());
                }
            }
            "pass" if test_name.is_some() => packages[idx].1.pass += 1,
            "skip" if test_name.is_some() => packages[idx].1.skip += 1,
            "fail" => {
                if let Some(test) = test_name {
                    packages[idx].1.fail += 1;
                    packages[idx].1.failed_tests.push(test);
                } else if let Some(failed_build) = ev
                    .get("FailedBuild")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    packages[idx].1.build_failed = true;
                    packages[idx].1.build_import = Some(failed_build.to_owned());
                } else {
                    packages[idx].1.package_failed = true;
                }
            }
            _ => {}
        }
    }

    let mut total_pass = 0usize;
    let mut total_fail = 0usize;
    let mut total_skip = 0usize;
    let mut total_build_fail = 0usize;
    let mut total_pkg_fail = 0usize;
    for (_, pkg) in &mut packages {
        total_pass += pkg.pass;
        total_fail += pkg.fail;
        total_skip += pkg.skip;
        if pkg.build_failed {
            if let Some(imp) = pkg.build_import.as_deref()
                && let Some(errs) = build_by_import.get(imp)
            {
                pkg.build_errors = errs.clone();
            }
            total_build_fail += 1;
        }
        if pkg.package_failed && pkg.fail == 0 && !pkg.build_failed {
            total_pkg_fail += 1;
        }
    }

    if total_pass == 0 && total_fail == 0 && total_build_fail == 0 && total_pkg_fail == 0 {
        return input.to_owned();
    }

    let mut out: Vec<String> = Vec::new();
    let mut header = format!(
        "Go test: {total_pass} passed, {} failed",
        total_fail + total_build_fail + total_pkg_fail
    );
    if total_skip > 0 {
        header.push_str(&format!(", {total_skip} skipped"));
    }
    out.push(format!("{header} in {} packages", packages.len()));

    for (name, pkg) in &packages {
        if !pkg.package_failed || pkg.fail > 0 || pkg.build_failed {
            continue;
        }
        out.push(format!("\n{} [FAIL]", compact_go_package(name)));
        for line in &pkg.package_output {
            out.push(format!("  {}", line.trim()));
        }
    }

    for (name, pkg) in &packages {
        if !pkg.build_failed {
            continue;
        }
        out.push(format!("\n{} [build failed]", compact_go_package(name)));
        for line in &pkg.build_errors {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                out.push(format!("  {trimmed}"));
            }
        }
    }

    for (name, pkg) in &packages {
        if pkg.fail == 0 {
            continue;
        }
        out.push(format!(
            "\n{} ({} passed, {} failed)",
            compact_go_package(name),
            pkg.pass,
            pkg.fail
        ));
        for test in &pkg.failed_tests {
            out.push(format!("  [FAIL] {test}"));
            if let Some(lines) = outputs_by_test.get(&(name.clone(), test.clone())) {
                for line in lines {
                    out.push(format!("     {}", line.trim()));
                }
            }
        }
    }

    let residual_joined = residual.join("\n");
    let residual_text = residual_joined.trim_end_matches('\n');
    if !residual_text.trim().is_empty() {
        out.push(format!("\n{residual_text}"));
    }

    out.join("\n").trim_end_matches('\n').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn git_diff_summarizes_changes() {
        assert_eq!(
            git_diff("diff --git a/a b/a\n@@ -1 +1 @@\n-old\n+new", 500),
            "\na\n  @@ -1 +1 @@\n  -old\n  +new\n  +1 -1"
        );
    }
    #[test]
    fn search_list_groups_paths() {
        assert_eq!(
            search_list("Result of search in '.' (total 2 files):\n- src/a\n- src/b"),
            "Result of search in '.' (total 2 files):\n2 files in 1 dirs:\n\nsrc/ (2):\n  a\n  b"
        );
    }
    #[test]
    fn grep_groups_matches_and_preserves_colons() {
        assert_eq!(
            grep("b:2: x:y\na:1: hello"),
            "2 matches in 2F:\n\n[file] a (1):\n     1: hello\n\n[file] b (1):\n     2: x:y\n\n"
        );
        assert_eq!(grep("no matches"), "no matches");
    }
    #[test]
    fn find_groups_unix_and_windows_paths() {
        assert_eq!(
            find("src/a\nsrc/b\nC:\\foo\\c"),
            "3 files in 2 dirs:\n\nC:/foo/  (1)\n  c\nsrc/  (2)\n  a\n  b\n"
        );
    }
    #[test]
    fn git_status_formats_porcelain() {
        assert_eq!(
            git_status("## main\nM  a\n M b\n?? c\n"),
            "* main\n+ Staged: 1 files\n   a\n~ Modified: 1 files\n   b\n? Untracked: 1 files\n   c"
        );
        assert_eq!(git_status(""), "Clean working tree");
    }
    #[test]
    fn tree_removes_summary_and_blank_edges() {
        assert_eq!(tree("\n.\n├── a\n\n1 directory, 1 file\n"), ".\n├── a");
    }
    #[test]
    fn truncation_threshold_and_numbered_suffix() {
        let short = (0..249)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(smart_truncate(&short), short);
        let long = format!("{short}\n249");
        assert!(smart_truncate(&long).contains("... +70 lines truncated\n190"));
        assert!(read_numbered(&long).contains("... +70 lines truncated (file continues)"));
    }
    #[test]
    fn deduplicates_runs_and_blank_lines() {
        assert_eq!(
            dedup_log("a\na\na\n\n\nb\nb"),
            "a\n\n  ... (2 duplicate lines)\nb\n  ... (1 duplicate lines)"
        );
        let many: String = (0..2500).map(|i| format!("log line {i}")).collect::<Vec<_>>().join("\n");
        let deduped = dedup_log(&many);
        assert!(deduped.contains("log line 2499"));
        assert!(!deduped.contains("truncated at"));
    }

    #[test]
    fn build_output_is_order_preserving_and_caps_warnings_only() {
        let jest = "\
npm warn deprecated inflight@1.0.6: This module is not supported
FAIL src/auth.test.js
  ● validates token
    Expected: 200
    Received: 401
Tests:       1 failed, 1 total";
        assert_eq!(build_output(jest), jest);

        let mut cargo_lines: Vec<String> = (0..20).map(|i| format!("   Compiling dep{i} v0.1.0")).collect();
        cargo_lines.push("warning: unused variable `x`".into());
        cargo_lines.push("   Compiling app v0.1.0".into());
        cargo_lines.push("    Finished `dev` profile".into());
        let cargo_out = build_output(&cargo_lines.join("\n"));
        assert!(cargo_out.contains("Compiled 20 packages"));
        assert!(cargo_out.contains("warning: unused variable `x`"));
        assert!(cargo_out.contains("   Compiling app v0.1.0"));
        assert!(cargo_out.contains("    Finished `dev` profile"));

        let npm_warns = [
            "npm warn deprecated a@1: x",
            "npm warn deprecated b@1: x",
            "npm warn deprecated c@1: x",
            "npm warn deprecated d@1: x",
            "npm warn one",
            "npm warn two",
            "yarn warn three",
            "npm warn four",
            "npm warn five",
            "npm warn six",
        ].join("\n");
        let warn_out = build_output(&npm_warns);
        assert!(warn_out.contains("... +1 more deprecated packages"));
        assert!(warn_out.contains("... +1 more warnings"));
    }

    #[test]
    fn git_status_uncapped_long_untracked_and_padded_numbered_guard() {
        let many_mod: String = std::iter::once("## main".to_owned())
            .chain((0..30).map(|i| format!(" M src/f{i}.rs")))
            .collect::<Vec<_>>()
            .join("\n");
        let gs = git_status(&many_mod);
        assert!(gs.contains("src/f29.rs"));
        assert!(!gs.contains("more"));

        let long_status = "\
On branch main
Unmerged paths:
\tboth modified:   conflict.txt
Untracked files:
  (use \"git add <file>...\" to include in what will be committed)
\tnew_a.txt
\tnew_b.txt

no changes added to commit (use \"git add\")";
        let ls_out = git_status(long_status);
        assert!(ls_out.contains("conflicts: 1 files\n   conflict.txt"));
        assert!(ls_out.contains("? Untracked: 2 files\n   new_a.txt\n   new_b.txt"));

        let padded: String = (200..210)
            .map(|i| format!("{i:>6}|func foo() error {{ return nil }}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(git_status(&padded), padded);
        assert!(git_status("On branch main\nnothing to commit, working tree clean\n").contains("clean — nothing to commit"));
    }

    #[test]
    fn tree_and_ls_keep_all_entries_and_noise_dirs() {
        let big_tree: String = (0..300).map(|i| format!("├── file{i}.js")).collect::<Vec<_>>().join("\n");
        let tout = tree(&big_tree);
        assert!(tout.contains("file299.js"));
        assert!(!tout.contains("more lines"));

        let ls_in = "total 16\ndrwxr-xr-x 2 u g 4096 Jan  1 12:00 node_modules\ndrwxr-xr-x 2 u g 4096 Jan  1 12:00 .git\ndrwxr-xr-x 2 u g 4096 Jan  1 12:00 src\n-rw-r--r-- 1 u g  100 Jan  1 12:00 main.js\n";
        let ls_out = ls(ls_in);
        assert!(ls_out.contains("node_modules/"));
        assert!(ls_out.contains(".git/"));
        assert!(ls_out.contains("src/"));
        assert!(ls_out.contains("main.js"));
    }

    #[test]
    fn pytest_keeps_failures_and_errors_verbatim() {
        let input = "\
============================= test session starts ==============================
collected 2 items
tests/test_a.py .F
=================================== FAILURES ===================================
_________________________________ test_fail ____________________________________
\x1b[31mE   assert 1 == 2\x1b[0m
=========================== short test summary info ============================";
        let out = pytest(input);
        assert!(!out.contains("test session starts"));
        assert!(out.starts_with("=================================== FAILURES"));
        assert!(out.contains("E   assert 1 == 2"));
        assert!(!out.contains('\x1b'));

        let pass_only = "============================= test session starts ==============================\n2 passed in 0.12s";
        assert_eq!(pytest(pass_only), pass_only);
    }

    #[test]
    fn go_test_json_handles_failures_builds_skips_and_bom() {
        let bom_stream = "\u{feff}{\"Action\":\"start\",\"Package\":\"example.com/app/pkg\"}\n\
{\"Action\":\"run\",\"Package\":\"example.com/app/pkg\",\"Test\":\"TestOk\"}\n\
{\"Action\":\"output\",\"Package\":\"example.com/app/pkg\",\"Test\":\"TestOk\",\"Output\":\"ok noise\\n\"}\n\
{\"Action\":\"pass\",\"Package\":\"example.com/app/pkg\",\"Test\":\"TestOk\"}\n\
{\"Action\":\"run\",\"Package\":\"example.com/app/pkg\",\"Test\":\"TestFail\"}\n\
{\"Action\":\"output\",\"Package\":\"example.com/app/pkg\",\"Test\":\"TestFail\",\"Output\":\"boom detail line\\n\"}\n\
{\"Action\":\"fail\",\"Package\":\"example.com/app/pkg\",\"Test\":\"TestFail\"}\n\
{\"Action\":\"fail\",\"Package\":\"example.com/app/pkg\"}\n\
{\"Action\":\"run\",\"Package\":\"example.com/app/other\",\"Test\":\"TestSkip\"}\n\
{\"Action\":\"skip\",\"Package\":\"example.com/app/other\",\"Test\":\"TestSkip\"}\n";
        assert!(is_go_test_json(bom_stream));
        let out = go_test(bom_stream);
        assert!(out.contains("Go test: 1 passed, 1 failed, 1 skipped in 2 packages"));
        assert!(out.contains("pkg (1 passed, 1 failed)"));
        assert!(out.contains("  [FAIL] TestFail"));
        assert!(out.contains("     boom detail line"));
        assert!(!out.contains("ok noise"));

        assert!(!is_go_test_json("not a go test stream\n{\"Action\":\"pass\",\"Package\":\"x\"}"));

        let build_err = "\
{\"Action\":\"build-output\",\"ImportPath\":\"example.com/p\",\"Output\":\"# example.com/p\\n\"}\n\
{\"Action\":\"build-output\",\"ImportPath\":\"example.com/p\",\"Output\":\"./a.go:10: undefined: foo\\n\"}\n\
{\"Action\":\"build-fail\",\"ImportPath\":\"example.com/p\"}\n\
{\"Action\":\"fail\",\"Package\":\"example.com/p\",\"FailedBuild\":\"example.com/p\"}\n";
        let bout = go_test(build_err);
        assert!(bout.contains("p [build failed]"));
        assert!(bout.contains("  ./a.go:10: undefined: foo"));
        assert!(!bout.contains("# example.com/p"));

        let start_only = "{\"Action\":\"start\",\"Package\":\"example.com/p\"}\n";
        assert!(is_go_test_json(start_only));
        assert_eq!(go_test(start_only), start_only);
    }
}
