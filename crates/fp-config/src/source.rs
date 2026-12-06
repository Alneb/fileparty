//! Reading config text: `% include` expansion and comment stripping, with every line keeping its
//! origin (file + line number) so errors point at the real source.
//!
//! Comment rule (upstream's, kept because existing configs depend on it): `#` starts a comment only
//! at the start of a line or after **two** spaces. `spinner: …solid #444` keeps its `#444`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{ConfigError, ErrorKind, Loc};

/// Includes nest at most this deep (also stops include cycles that slip past the path check).
const MAX_INCLUDE_DEPTH: usize = 16;

/// One meaningful (non-blank, non-comment) config line.
#[derive(Debug, Clone)]
pub struct Line {
    pub loc: Loc,
    /// Comment removed, whitespace trimmed.
    pub text: String,
}

/// Read `path` (a file, or a folder of `*.conf` files read in name order), expanding includes.
pub fn read(path: &Path) -> Result<Vec<Line>, ConfigError> {
    let mut out = Vec::new();
    read_into(path, &mut Vec::new(), &mut out)?;
    Ok(out)
}

/// Split already-loaded text (tests, `-c -`). Includes resolve relative to the working directory.
pub fn from_str(name: &str, text: &str) -> Result<Vec<Line>, ConfigError> {
    let mut out = Vec::new();
    let file: Arc<Path> = Arc::from(Path::new(name));
    push_lines(
        &file,
        text,
        Path::new("."),
        &mut vec![file.to_path_buf()],
        &mut out,
    )?;
    Ok(out)
}

fn read_into(
    path: &Path,
    stack: &mut Vec<PathBuf>,
    out: &mut Vec<Line>,
) -> Result<(), ConfigError> {
    let io_err =
        |e: std::io::Error| ConfigError::new(Loc::file(path), ErrorKind::Io(e.to_string()));
    let real = path.canonicalize().map_err(io_err)?;
    if stack.contains(&real) {
        return Err(ConfigError::new(Loc::file(path), ErrorKind::IncludeCycle));
    }
    if stack.len() >= MAX_INCLUDE_DEPTH {
        return Err(ConfigError::new(Loc::file(path), ErrorKind::IncludeDepth));
    }

    if real.is_dir() {
        let mut names: Vec<PathBuf> = std::fs::read_dir(&real)
            .map_err(io_err)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                !n.starts_with('.') && n.to_ascii_lowercase().ends_with(".conf")
            })
            .collect();
        names.sort();
        stack.push(real);
        for p in names {
            read_into(&p, stack, out)?;
        }
        stack.pop();
        return Ok(());
    }

    let text = std::fs::read_to_string(&real).map_err(io_err)?;
    let file: Arc<Path> = Arc::from(path);
    let dir = real.parent().unwrap_or(Path::new("/")).to_path_buf();
    stack.push(real);
    push_lines(&file, &text, &dir, stack, out)?;
    stack.pop();
    Ok(())
}

fn push_lines(
    file: &Arc<Path>,
    text: &str,
    dir: &Path,
    stack: &mut Vec<PathBuf>,
    out: &mut Vec<Line>,
) -> Result<(), ConfigError> {
    for (i, raw) in text.lines().enumerate() {
        let loc = Loc {
            file: Some(file.clone()),
            line: i + 1,
        };
        let text = strip_comment(&raw.replace('\t', " "));
        if text.is_empty() {
            continue;
        }
        if let Some(inc) = text.strip_prefix("% ") {
            read_into(&dir.join(inc.trim()), stack, out).map_err(|e| e.included_from(loc))?;
            continue;
        }
        out.push(Line { loc, text });
    }
    Ok(())
}

fn strip_comment(raw: &str) -> String {
    let body = raw.split("  #").next().unwrap_or("").trim();
    if body.starts_with('#') {
        String::new()
    } else {
        body.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_need_two_spaces() {
        assert_eq!(strip_comment("  e2ds  # index"), "e2ds");
        assert_eq!(strip_comment("# whole line"), "");
        assert_eq!(strip_comment("    #indented"), "");
        assert_eq!(
            strip_comment("spinner: a solid #444"),
            "spinner: a solid #444"
        );
    }

    #[test]
    fn includes_expand_relative_and_detect_cycles() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("main.conf"),
            "[global]\n  % sub/extra.conf\n  e2ds\n",
        )
        .unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        std::fs::write(
            d.path().join("sub/extra.conf"),
            "  e2ts  # from the include\n",
        )
        .unwrap();
        let lines = read(&d.path().join("main.conf")).unwrap();
        let texts: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["[global]", "e2ts", "e2ds"]);
        assert!(lines[1].loc.to_string().ends_with("extra.conf:1"));

        std::fs::write(d.path().join("loop.conf"), "% loop.conf\n").unwrap();
        let e = read(&d.path().join("loop.conf")).unwrap_err();
        assert!(matches!(e.kind, ErrorKind::IncludeCycle), "{e}");
    }
}
