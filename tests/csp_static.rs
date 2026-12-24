#![allow(clippy::unwrap_used, clippy::expect_used)]
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files(dir: &str, ext: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root().join(dir)];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == ext) {
                let rel = p.strip_prefix(root()).unwrap().display().to_string();
                out.push((rel, fs::read_to_string(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn non_test(src: &str) -> &str {
    let mut from = 0;
    while let Some(i) = src[from..].find("#[cfg(test)]\n") {
        let at = from + i;
        let next = src[at..].lines().nth(1).unwrap_or("");
        if next.contains("mod tests") {
            return &src[..at];
        }
        from = at + 1;
    }
    src
}

fn without_template_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(i) = rest.find("{#") {
        out.push_str(&rest[..i]);
        let end = rest[i..].find("#}").map_or(rest.len(), |j| i + j + 2);
        out.extend(rest[i..end].chars().filter(|c| *c == '\n'));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn inline_handler(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while let Some(j) = line[i..].find(" on") {
        let start = i + j + 3;
        let name_len = line[start..]
            .bytes()
            .take_while(|b| b.is_ascii_lowercase())
            .count();
        if name_len > 0
            && bytes.get(start + name_len) == Some(&b'=')
            && bytes.get(start + name_len + 1) == Some(&b'"')
        {
            return true;
        }
        i = start;
    }
    false
}

fn markup_offences(line: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    if line.contains("style=\"") || line.contains("style='") || line.contains("style=\\\"") {
        found.push("style attribute");
    }
    if inline_handler(line) {
        found.push("on* handler");
    }
    if line.contains("<script>") || line.contains("<script type=\"text/javascript\">") {
        found.push("inline script");
    }
    if line.contains("hx-on") {
        found.push("hx-on");
    }
    if line.contains("hx-confirm") {
        found.push("hx-confirm");
    }
    if line.contains("hx-trigger=\"")
        && line[line.find("hx-trigger=\"").unwrap_or(0)..]
            .split('"')
            .nth(1)
            .is_some_and(|t| t.contains('['))
    {
        found.push("hx-trigger filter");
    }
    if line.contains("javascript:") {
        found.push("javascript: URL");
    }
    if line.contains("hx-vals='js:") || line.contains("hx-vals=\"js:") || line.contains("hx-vars") {
        found.push("hx-vals js:");
    }
    found
}

#[test]
fn no_template_or_handler_emits_inline_code() {
    let mut offenders = Vec::new();
    for (name, src) in files("src/web/templates", "html") {
        for (n, line) in without_template_comments(&src).lines().enumerate() {
            for what in markup_offences(line) {
                offenders.push(format!("{name}:{}: {what}", n + 1));
            }
        }
    }
    for (name, src) in files("src/web", "rs") {
        for (n, line) in non_test(&src).lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for what in markup_offences(line) {
                offenders.push(format!("{name}:{}: {what}", n + 1));
            }
        }
    }
    let mut scripts = files("assets/js", "js");
    scripts.push((
        "assets/app.js".into(),
        fs::read_to_string(root().join("assets/app.js")).unwrap(),
    ));
    for (name, src) in scripts {
        for (n, line) in src.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for call in ["confirm(", "alert(", "prompt("] {
                let mut rest = code;
                while let Some(i) = rest.find(call) {
                    let before = rest[..i].chars().last();
                    let member = rest[..i].ends_with("installEvent.");
                    let word = before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
                    if !word || (before == Some('.') && !member) {
                        offenders.push(format!("{name}:{}: {call}", n + 1));
                    }
                    rest = &rest[i + call.len()..];
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "inline code:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_static_scan_reads_the_files_it_claims_to() {
    assert!(Path::new(&root().join("src/web/templates/layout.html")).exists());
    assert!(!files("src/web/templates", "html").is_empty());
}

#[test]
fn no_template_polls() {
    let mut offenders = Vec::new();
    for (name, src) in files("src/web/templates", "html") {
        for (n, line) in without_template_comments(&src).lines().enumerate() {
            let mut rest = line;
            while let Some(i) = rest.find("every ") {
                let after = &rest[i + 6..];
                let digits = after
                    .chars()
                    .take_while(|c| {
                        c.is_ascii_digit()
                            || *c == '{'
                            || *c == ' '
                            || c.is_alphanumeric()
                            || *c == '}'
                    })
                    .collect::<String>();
                if after.starts_with(|c: char| c.is_ascii_digit() || c == '{')
                    && digits.contains('s')
                {
                    offenders.push(format!("{name}:{}: {line}", n + 1));
                    break;
                }
                rest = after;
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "polling triggers:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_css_sets_a_px_root_font_size_or_text_below_12px() {
    let mut offenders = Vec::new();
    for (name, src) in files("assets/css", "css") {
        for (n, line) in src.lines().enumerate() {
            let t = line.trim();
            if (t.starts_with("html") || t.starts_with(":root"))
                && t.contains("font-size")
                && t.contains("px")
            {
                offenders.push(format!("{name}:{}: px root font size", n + 1));
            }
            let mut rest = line;
            while let Some(i) = rest.find("font-size:") {
                let v = rest[i + 10..].trim_start();
                let num: String = v
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                let unit = &v[num.len()..];
                if let Ok(x) = num.parse::<f64>() {
                    let px = if unit.starts_with("rem") {
                        Some(x * 14.0)
                    } else if unit.starts_with("px") {
                        Some(x)
                    } else {
                        None
                    };
                    if px.is_some_and(|p| p > 0.0 && p < 12.0) {
                        offenders.push(format!("{name}:{}: {}", n + 1, line.trim()));
                    }
                }
                rest = &rest[i + 10..];
            }
        }
    }
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
}

#[test]
fn the_extension_panel_has_no_inline_code_or_literal_colours() {
    let mut offenders = Vec::new();
    for ext in ["html", "js", "css"] {
        for (name, src) in files("extension/shared", ext) {
            for (n, line) in src.lines().enumerate() {
                if ext == "html" {
                    for what in markup_offences(line) {
                        offenders.push(format!("{name}:{}: {what}", n + 1));
                    }
                }
                let code = if ext == "js" {
                    line.split("//").next().unwrap_or("")
                } else {
                    line
                };
                let hex = code.char_indices().any(|(i, c)| {
                    c == '#' && {
                        let h: String = code[i + 1..]
                            .chars()
                            .take_while(|c| c.is_ascii_hexdigit())
                            .collect();
                        matches!(h.len(), 3 | 4 | 6 | 8)
                            && !code[i + 1 + h.len()..]
                                .starts_with(|c: char| c.is_alphanumeric() || c == '-')
                    }
                });
                if ext != "html"
                    && (hex
                        || code.contains("rgb(")
                        || code.contains("rgba(")
                        || code.contains("hsl("))
                {
                    offenders.push(format!("{name}:{}: literal colour: {}", n + 1, line.trim()));
                }
                if ext == "css" && code.contains("@import") {
                    offenders.push(format!("{name}:{}: @import", n + 1));
                }
                if ext == "js"
                    && (code.contains("confirm(")
                        || code.contains("alert(")
                        || code.contains("prompt("))
                {
                    offenders.push(format!("{name}:{}: native dialog", n + 1));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
}

#[test]
fn unsafe_is_allowed_only_in_the_contained_ffi_modules() {
    let allowed = ["src/infer/whisper.rs", "src/vector/sqlite.rs"];
    let mut found = Vec::new();
    for (name, src) in files("src", "rs") {
        if src.contains("allow(unsafe_code)") {
            found.push(name);
        }
    }
    found.sort();
    assert_eq!(
        found, allowed,
        "allow(unsafe_code) outside the contained FFI"
    );
    // In the vector store the allowance is one function's, not the file's.
    let sqlite = fs::read_to_string(root().join("src/vector/sqlite.rs")).unwrap();
    let allows: Vec<&str> = sqlite.split("allow(unsafe_code)").collect();
    assert_eq!(allows.len(), 2, "one allowance in src/vector/sqlite.rs");
    assert!(
        !allows[0].ends_with("#![")
            && allows[1]
                .trim_start_matches(']')
                .trim_start()
                .starts_with("fn register()"),
        "the allowance in src/vector/sqlite.rs is on `register()` alone"
    );
    let cargo = fs::read_to_string(root().join("Cargo.toml")).unwrap();
    assert!(cargo.contains("unsafe_code = \"deny\""));
}

#[test]
fn no_literal_colour_outside_the_token_file() {
    let mut offenders = Vec::new();
    for (name, src) in files("assets/css", "css") {
        if name.ends_with("00-tokens.css") {
            continue;
        }
        for (n, line) in src.lines().enumerate() {
            let code = line.split("/*").next().unwrap_or("");
            let hex = code.char_indices().any(|(i, c)| {
                c == '#' && {
                    let h: String = code[i + 1..]
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit())
                        .collect();
                    matches!(h.len(), 3 | 4 | 6 | 8)
                        && !code[i + 1 + h.len()..]
                            .starts_with(|c: char| c.is_alphanumeric() || c == '-')
                }
            });
            if hex
                || ["rgb(", "rgba(", "hsl(", "hsla(", "oklch("]
                    .iter()
                    .any(|f| code.contains(f))
            {
                offenders.push(format!("{name}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
}

fn runtime_query_lines(src: &str) -> Vec<usize> {
    let calls = [
        "sqlx::query(",
        "sqlx::query_as(",
        "sqlx::query_scalar(",
        "query_as::<",
        "query_scalar::<",
        "sqlx::query::<",
        "sqlx::raw_sql(",
    ];
    src.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim_start().starts_with("//") && calls.iter().any(|c| l.contains(c)))
        .map(|(n, _)| n)
        .collect()
}

#[test]
fn every_runtime_query_says_why() {
    let mut offenders = Vec::new();
    let mut sources = files("src", "rs");
    sources.extend(files("tests", "rs"));
    for (name, src) in sources.iter().filter(|(n, _)| n != "tests/csp_static.rs") {
        let lines: Vec<&str> = src.lines().collect();
        for n in runtime_query_lines(src) {
            let why = lines[n.saturating_sub(3)..n]
                .iter()
                .any(|l| l.trim_start().starts_with("// runtime:"));
            if !why {
                offenders.push(format!(
                    "{name}:{}: runtime query without `// runtime:`",
                    n + 1
                ));
            }
        }
    }
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
}

/// The string literals of the macro call whose arguments start at `src`, joined.
fn macro_literals(src: &str) -> String {
    let b = src.as_bytes();
    let (mut out, mut depth, mut i) = (String::new(), 1, 0);
    while i < b.len() && depth > 0 {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i += src[i..].find('\n').unwrap_or(src.len() - i);
                continue;
            }
            b'"' => {
                let hashes = b[..i].iter().rev().take_while(|c| **c == b'#').count();
                let raw = b[..i - hashes].ends_with(b"r");
                let close = format!("\"{}", "#".repeat(if raw { hashes } else { 0 }));
                let start = i + 1;
                i = start;
                while i < b.len() && !src[i..].starts_with(&close) {
                    i += if !raw && b[i] == b'\\' { 2 } else { 1 };
                    while !src.is_char_boundary(i) {
                        i += 1;
                    }
                }
                out.push_str(&src[start..i]);
                out.push(' ');
                i += close.len();
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Whether `sql` asks for every column: `*`, `t.*`, `RETURNING *`; not `COUNT(*)` or a product.
fn asks_for_every_column(sql: &str) -> bool {
    sql.match_indices('*').any(|(i, _)| {
        let before = sql[..i].trim_end().to_ascii_uppercase();
        before.ends_with(['.', ','])
            || ["SELECT", "DISTINCT", "ALL", "RETURNING"]
                .iter()
                .any(|w| before.ends_with(w))
    })
}

/// The checked macros read columns by position, in today's schema's order; a base that gained a
/// column by `ALTER TABLE` has it at the end. Runtime queries read by name.
#[test]
fn no_checked_query_asks_for_every_column() {
    let macros = [
        "query!(",
        "query_as!(",
        "query_scalar!(",
        "query_unchecked!(",
        "query_as_unchecked!(",
        "query_scalar_unchecked!(",
        "_rows!(",
    ];
    let mut seen = 0;
    let mut offenders = Vec::new();
    for (name, src) in files("src", "rs") {
        assert!(
            !src.contains("query_file"),
            "{name}: this test cannot read it"
        );
        for m in macros {
            for (i, _) in src.match_indices(m) {
                seen += 1;
                if asks_for_every_column(&macro_literals(&src[i + m.len()..])) {
                    let line = src[..i].matches('\n').count() + 1;
                    offenders.push(format!("{name}:{line}: name the columns"));
                }
            }
        }
    }
    assert!(seen > 500, "only {seen} checked queries were found");
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));

    for sql in [
        "SELECT * FROM t",
        "SELECT DISTINCT\n a.* FROM a",
        "SELECT 1, * FROM t",
        "DELETE FROM t RETURNING *",
    ] {
        assert!(asks_for_every_column(sql), "{sql}");
    }
    assert!(!asks_for_every_column("SELECT COUNT(*), a * 2 FROM t"));
    let call = "Row, r#\"SELECT \"a\", ')' \"# + \"* FROM t\", *id) \"SELECT *\"";
    assert_eq!(macro_literals(call), "SELECT \"a\", ')'  * FROM t ");
}

fn comment_line(ext: &str, line: &str) -> bool {
    let t = line.trim_start();
    match ext {
        "rs" | "js" | "kt" => t.starts_with("//"),
        "toml" | "yml" | "sh" => t.starts_with('#') && !t.starts_with("#!") && !t.starts_with("#["),
        _ => false,
    }
}

fn long_blocks(name: &str, src: &str, max: usize) -> Vec<String> {
    let ext = name.rsplit('.').next().unwrap_or("");
    let mut out = Vec::new();
    let mut run = 0;
    let mut start = 0;
    for (n, line) in src.lines().chain(std::iter::once("")).enumerate() {
        if comment_line(ext, line) {
            if run == 0 {
                start = n + 1;
            }
            run += 1;
        } else {
            if run > max {
                out.push(format!("{name}:{start}: {run} lines"));
            }
            run = 0;
        }
    }
    for (open, close) in [("{#", "#}"), ("/*", "*/")] {
        if (open == "{#" && ext != "html") || (open == "/*" && !matches!(ext, "css" | "js")) {
            continue;
        }
        let mut rest = src;
        let mut offset = 0;
        while let Some(i) = rest.find(open) {
            // In JS a `/*` inside a string (an Accept header, a match pattern) is not a comment.
            let at = offset + i;
            let line_start = src[..at].rfind('\n').map_or(0, |n| n + 1);
            if ext == "js" && !src[line_start..at].trim().is_empty() {
                offset += i + open.len();
                rest = &rest[i + open.len()..];
                continue;
            }
            let end = rest[i..]
                .find(close)
                .map_or(rest.len(), |j| i + j + close.len());
            let lines = rest[i..end].lines().count();
            if lines > max {
                let at = src[..offset + i].lines().count() + 1;
                out.push(format!("{name}:{at}: {lines} lines"));
            }
            offset += end;
            rest = &rest[end..];
        }
    }
    out
}

fn commented_files() -> Vec<(String, String)> {
    let mut all = Vec::new();
    for (dir, ext) in [
        ("src", "rs"),
        ("tests", "rs"),
        ("examples", "rs"),
        ("src/web/templates", "html"),
        ("assets/css", "css"),
        ("assets/js", "js"),
        ("extension/shared", "js"),
        ("extension/shared", "css"),
        ("extension/shared", "html"),
        (".github/workflows", "yml"),
        ("scripts", "sh"),
    ] {
        all.extend(
            files(dir, ext)
                .into_iter()
                .filter(|(n, _)| !n.contains("-oc-") && !n.ends_with("00-tokens.css")),
        );
    }
    for f in ["build.rs", "Cargo.toml", "install.sh", "assets/app.js"] {
        all.push((f.to_string(), fs::read_to_string(root().join(f)).unwrap()));
    }
    all.sort();
    all.dedup();
    all
}

#[test]
fn no_comment_block_is_longer_than_three_lines() {
    let offenders: Vec<String> = commented_files()
        .iter()
        .flat_map(|(n, s)| long_blocks(n, s, 3))
        .collect();
    assert!(
        offenders.is_empty(),
        "{} comment blocks over three lines:\n{}",
        offenders.len(),
        offenders.join("\n")
    );
}

#[test]
fn comment_lines_are_under_8_percent_of_src() {
    let (mut comments, mut lines) = (0usize, 0usize);
    for (_, src) in files("src", "rs") {
        lines += src.lines().count();
        comments += src.lines().filter(|l| comment_line("rs", l)).count();
    }
    let share = comments as f64 / lines as f64;
    assert!(
        share < 0.08,
        "{comments} of {lines} lines are comments ({:.1} %)",
        share * 100.0
    );
}

#[test]
fn no_background_judgement_is_made_by_a_chat_model() {
    let gone = [
        "DEDUPE_SYSTEM",
        "LINK_SYSTEM",
        "REAP_SYSTEM",
        "dedupe_schema",
        "link_schema",
        "reap_schema",
        "parse_dedupe",
        "parse_link",
        "parse_reap",
        "for_judging",
        "for_link_judging",
        "for_reaping",
        "(attempt {",
    ];
    let mut left = Vec::new();
    for (name, src) in files("src", "rs") {
        for g in gone {
            if src.contains(g) {
                left.push(format!("{name}: {g}"));
            }
        }
    }
    for name in ["dedupe", "associate", "reap"] {
        let path = format!("src/jobs/{name}.rs");
        let src = fs::read_to_string(root().join(&path)).unwrap();
        if non_test(&src).contains(".complete(") {
            left.push(format!("{path}: .complete("));
        }
    }
    assert!(left.is_empty(), "{}", left.join("\n"));
}

fn tracked(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap()
}

#[test]
fn a_release_follows_only_a_push_to_this_repository() {
    let y = tracked(".github/workflows/release.yml");
    let gate = y
        .lines()
        .find(|l| l.trim_start().starts_with("if:") && l.contains("workflow_run.conclusion"))
        .expect("the version job's gate");
    for wanted in [
        "github.event.workflow_run.event == 'push'",
        "github.event.workflow_run.head_repository.full_name == github.repository",
    ] {
        assert!(gate.contains(wanted), "the release gate lacks `{wanted}`");
    }
}

#[test]
fn vendoring_keeps_what_the_archive_already_holds() {
    for path in [".github/workflows/release.yml", "scripts/bundle.sh"] {
        for line in tracked(path)
            .lines()
            .filter(|l| l.contains("cargo vendor "))
        {
            assert!(line.contains("--no-delete"), "{path}: {}", line.trim());
        }
    }
}

#[test]
fn a_docs_only_release_is_judged_against_the_last_tag() {
    let y = tracked(".github/workflows/release.yml");
    assert!(!y.contains("git diff --name-only HEAD^ HEAD"));
    assert!(y.contains("git describe --tags --abbrev=0"));
}

#[test]
fn the_whisper_shim_lets_no_exception_out() {
    // An exception unwinding out of `extern "C"` into Rust is undefined behaviour, and whisper.cpp
    // throws from state setup and allocates throughout.
    let shim = tracked("vendor/whisper.cpp/engram_whisper.cpp");
    for entry in [
        "engram_whisper_open(",
        "engram_whisper_run(",
        "engram_whisper_close(",
    ] {
        let from = shim.find(entry).unwrap_or_else(|| panic!("no {entry}"));
        let body = &shim[from..];
        let end = body.find("\n}\n").unwrap_or(body.len());
        assert!(
            body[..end].contains("catch (...)"),
            "{entry} can throw into Rust"
        );
    }
}
