//! Finds the place in the PDF that belongs to a line of the source, and the other way round.
//!
//! TeX records this in a `.synctex.gz` file next to the PDF. The `synctex` program, which is part
//! of TeX Live, answers questions about it. It runs as a separate process with a time limit,
//! because the file may come with a project that somebody else made.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;

use crate::compile::{find_program, last_good};
use crate::error::{AppError, Result};
use crate::files::BUILD_DIR;
use crate::paths::ProjectRoot;
use crate::program;

const TIME_LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(2);
/// Answers are short. Anything longer is not worth reading.
const ANSWER_LIMIT: u64 = 1024 * 1024;
/// Protects against a small file that unpacks into an enormous one.
const UNPACKED_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// Lines of one paragraph are closer together than this, in points.
const LINE_GAP: f64 = 14.0;

/// A rectangle on a page, in points from the top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    /// Counted from 1.
    pub page: u32,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLine {
    /// Relative to the project.
    pub file: String,
    /// Counted from 1.
    pub line: u32,
}

/// Where `line` of `file` ended up in the last PDF without errors.
pub fn find_in_pdf(
    root: &ProjectRoot,
    main_file: &str,
    file: &str,
    line: u32,
) -> Result<Option<Spot>> {
    let record = Record::open(root, main_file)?;
    let wanted = root.resolve_existing(file)?;
    // TeX has names of its own for files, such as "build/../chapters/one.tex".
    for (name, _) in record.inputs.iter().filter(|(_, real)| *real == wanted) {
        let mut query = OsString::from(format!("{line}:0:"));
        query.push(name);
        let answer = ask([
            OsStr::new("view"),
            OsStr::new("-i"),
            &query,
            OsStr::new("-o"),
            record.pdf.as_os_str(),
        ])?;
        if let Some(spot) = first_spot(&answer) {
            return Ok(Some(spot));
        }
    }
    Ok(None)
}

/// Which line a point on a page comes from, or `None` if it isn't from a file of the user's.
pub fn find_source(
    root: &ProjectRoot,
    main_file: &str,
    page: u32,
    x: f64,
    y: f64,
) -> Result<Option<SourceLine>> {
    let record = Record::open(root, main_file)?;
    let mut query = OsString::from(format!("{page}:{x:.2}:{y:.2}:"));
    query.push(&record.pdf);
    let answer = ask([OsStr::new("edit"), OsStr::new("-o"), &query])?;
    let Some((name, line)) = first_source(&answer) else {
        return Ok(None);
    };
    let real = record.inputs.iter().find(|(input, _)| input == name);
    let inside = real.and_then(|(_, real)| real.strip_prefix(root.path()).ok());
    Ok(inside
        // The table of contents and the bibliography are read from generated files.
        .filter(|path| !path.starts_with(BUILD_DIR))
        .and_then(Path::to_str)
        .map(|file| SourceLine {
            file: file.to_owned(),
            line,
        }))
}

/// The PDF and the files it was made from.
struct Record {
    pdf: PathBuf,
    /// Every file by the name TeX gave it, with its real location now.
    inputs: Vec<(OsString, PathBuf)>,
}

impl Record {
    fn open(root: &ProjectRoot, main_file: &str) -> Result<Self> {
        let missing =
            || AppError::Compile("There is no PDF yet. Compile the project first.".into());
        let pdf = last_good(root, main_file, "pdf")?.ok_or_else(missing)?;
        let synctex = last_good(root, main_file, "synctex.gz")?.ok_or_else(missing)?;
        let file = File::open(&synctex).map_err(|e| AppError::io("read the SyncTeX file", e))?;
        let names = input_names(BufReader::new(GzDecoder::new(file).take(UNPACKED_LIMIT)));

        // The recorded paths are absolute, and wrong once the project folder has been moved. The
        // main file always comes first, which tells where the project was.
        let depth = Path::new(main_file).components().count();
        let old_root = names
            .first()
            .and_then(|main| plain(main).ancestors().nth(depth).map(Path::to_path_buf));
        let inputs = names
            .into_iter()
            .filter_map(|name| {
                let path = plain(&name);
                let inside = old_root
                    .as_ref()
                    .and_then(|old| path.strip_prefix(old).ok());
                let now = inside.map_or_else(|| path.clone(), |inside| root.path().join(inside));
                let real = now.canonicalize().ok()?;
                Some((name, real))
            })
            .collect();
        Ok(Self { pdf, inputs })
    }
}

/// The path without `.` in the middle. TeX writes `/project/./main.tex`.
fn plain(name: &OsStr) -> PathBuf {
    Path::new(name).components().collect()
}

/// Reads the names from lines like `Input:12:/project/./main.tex`.
fn input_names(mut reader: impl BufRead) -> Vec<OsString> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut line = Vec::new();
    // A damaged file ends early. What came before the damage is still good.
    while matches!(reader.read_until(b'\n', &mut line), Ok(1..)) {
        if let Some(rest) = line.strip_prefix(b"Input:")
            && let Some(colon) = rest.iter().position(|byte| *byte == b':')
        {
            let name = OsStr::from_bytes(rest[colon + 1..].trim_ascii_end()).to_owned();
            if seen.insert(name.clone()) {
                names.push(name);
            }
        }
        line.clear();
    }
    names
}

/// Runs `synctex` and returns what it prints.
fn ask<const N: usize>(arguments: [&OsStr; N]) -> Result<String> {
    if find_program("synctex").is_none() {
        return Err(AppError::Compile(
            "Jumping between the editor and the PDF needs the program “synctex”, which isn't \
             installed. It is part of the packages texlive-binaries on Debian and Ubuntu and \
             texlive-bin on Arch. On Fedora, run: sudo dnf install /usr/bin/synctex"
                .into(),
        ));
    }
    let failed = |e| AppError::io("run synctex", e);
    // A file rather than a pipe, so that a long answer can't block the program.
    let mut output = tempfile::tempfile().map_err(failed)?;
    let mut child = program::installed("synctex")
        .args(arguments)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(failed)?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    let deadline = Instant::now() + TIME_LIMIT;
    while child.try_wait().map_err(failed)?.is_none() {
        if Instant::now() > deadline {
            // This fails only if the program has just ended by itself.
            let _ = child.kill();
            child.wait().map_err(failed)?;
            return Err(AppError::Compile(
                "Finding the matching place took too long.".into(),
            ));
        }
        thread::sleep(POLL);
    }
    output.seek(SeekFrom::Start(0)).map_err(failed)?;
    let mut bytes = Vec::new();
    output
        .take(ANSWER_LIMIT)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The first `Input:` and `Line:` of an answer to `synctex edit`.
fn first_source(answer: &str) -> Option<(&str, u32)> {
    let mut lines = answer.lines();
    let name = lines.find_map(|line| line.strip_prefix("Input:"))?;
    let line = lines.find_map(|line| line.strip_prefix("Line:"))?;
    line.parse().ok().filter(|n| *n > 0).map(|n| (name, n))
}

/// Puts the boxes of an answer to `synctex view` together. The best match comes first, followed
/// by the other lines of the paragraph. Boxes further away are left out: they belong to a
/// footnote, or to the header of a page that happened to end at this line.
fn first_spot(answer: &str) -> Option<Spot> {
    let mut boxes: Vec<Spot> = Vec::new();
    for line in answer.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key == "Page" {
            boxes.push(Spot {
                page: value.parse().ok()?,
                left: 0.0,
                top: 0.0,
                width: 0.0,
                height: 0.0,
            });
        } else if let Some(last) = boxes.last_mut() {
            let number = value.parse().ok().filter(|n: &f64| n.is_finite());
            match (key, number) {
                ("h", Some(number)) => last.left = number,
                // The bottom, until the height is known.
                ("v", Some(number)) => last.top = number,
                ("W", Some(number)) => last.width = number,
                ("H", Some(number)) => {
                    last.height = number;
                    last.top -= number;
                }
                _ => {}
            }
        }
    }
    let first = *boxes.first()?;
    let mut spot = *boxes
        .iter()
        .find(|b| b.page == first.page && b.width > 0.0)
        .unwrap_or(&first);
    let mut rest: Vec<Spot> = boxes
        .into_iter()
        .filter(|b| b.page == spot.page && b.width > 0.0)
        .collect();
    loop {
        let before = rest.len();
        rest.retain(|b| {
            let beside = b.left < spot.left + spot.width && spot.left < b.left + b.width;
            let close =
                b.top < spot.top + spot.height + LINE_GAP && spot.top < b.top + b.height + LINE_GAP;
            if beside && close {
                let right = (spot.left + spot.width).max(b.left + b.width);
                let bottom = (spot.top + spot.height).max(b.top + b.height);
                spot.left = spot.left.min(b.left);
                spot.top = spot.top.min(b.top);
                spot.width = right - spot.left;
                spot.height = bottom - spot.top;
            }
            !(beside && close)
        });
        if rest.len() == before {
            return Some(spot);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::compile::{Compiler, Job, Outcome};
    use crate::project::Engine;
    use std::fs;

    fn answer(boxes: &[(u32, f64, f64, f64, f64)]) -> String {
        boxes
            .iter()
            .map(|(page, h, v, w, height)| {
                format!(
                    "Output:x.pdf\nPage:{page}\nx:1.0\ny:1.0\nh:{h}\nv:{v}\nW:{w}\nH:{height}\n"
                )
            })
            .collect()
    }

    #[test]
    fn puts_the_lines_of_a_paragraph_together() {
        let spot = first_spot(&answer(&[
            (3, 100.0, 272.0, 340.0, 9.0),
            (3, 100.0, 332.0, 340.0, 9.0), // Not in order.
            (3, 100.0, 284.0, 340.0, 9.0),
            (3, 100.0, 308.0, 340.0, 9.0),
            (3, 100.0, 296.0, 340.0, 9.0),
            (3, 100.0, 320.0, 340.0, 9.0),
            (3, 100.0, 720.0, 340.0, 9.0), // A footnote.
            (4, 100.0, 80.0, 340.0, 9.0),
        ]))
        .unwrap();
        assert_eq!((spot.page, spot.left, spot.width), (3, 100.0, 340.0));
        assert_eq!((spot.top, spot.height), (263.0, 69.0));
        assert!(first_spot("SyncTeX result begin\nSyncTeX result end\n").is_none());
        assert!(first_spot("Page:x\nh:1").is_none());
    }

    #[test]
    fn reads_names_and_lines() {
        let text = b"SyncTeX Version:1\nInput:1:/a b/./main.tex\nInput:2:/x:y.tex\n{1\nInput:1:/a b/./main.tex\nInput:";
        let names = input_names(&text[..]);
        assert_eq!(names, ["/a b/./main.tex", "/x:y.tex"]);
        assert_eq!(plain(&names[0]), Path::new("/a b/main.tex"));
        let source = first_source("Output:x\nInput:/a b/./main.tex\nLine:12\nColumn:-1\n");
        assert_eq!(source, Some(("/a b/./main.tex", 12)));
        assert_eq!(first_source("Input:/a\nLine:-1\n"), None);
    }

    const MAIN: &str = "\\documentclass{report}\n\\begin{document}\n\\tableofcontents\n\
        \\include{my chapters/one}\n\\chapter{Tail}\nLast words of the whole text.\n\n\\input{../shared/b}\n\\end{document}\n";

    fn project(engine: Engine) -> Option<(tempfile::TempDir, ProjectRoot)> {
        if find_program("synctex").is_none() {
            eprintln!("skipped: synctex is not installed");
            return None;
        }
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("my project");
        for (path, content) in [
            ("thesis/main.tex", MAIN),
            (
                "thesis/my chapters/one.tex",
                "\\chapter{One}\nAlpha is the first of them.\n\nBeta is the next one here.\n\n\\newpage\nGamma is on a new page.\n",
            ),
            (
                "shared/b.tex",
                "Delta is in another folder.\n\nEpsilon is in there too.\n",
            ),
            ("notes.tex", "Not part of it.\n"),
        ] {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let root = ProjectRoot::open(&folder).unwrap();
        let job = Job {
            main_file: "thesis/main.tex".into(),
            engine,
            shell_escape: false,
        };
        match Compiler::default().run(&root, &job).unwrap().outcome {
            Outcome::Succeeded => Some((tmp, root)),
            Outcome::MissingTools { .. } => {
                eprintln!("skipped: LaTeX is not installed");
                None
            }
            other => panic!("{other:?}"),
        }
    }

    /// Goes from a line to the PDF and back again, which must lead to the same line.
    fn check_round_trips(root: &ProjectRoot) {
        for (file, line, page) in [
            ("thesis/my chapters/one.tex", 2, 2),
            ("thesis/my chapters/one.tex", 4, 2),
            ("thesis/my chapters/one.tex", 7, 3),
            ("thesis/main.tex", 6, 4),
            ("shared/b.tex", 1, 4),
            ("shared/b.tex", 3, 4),
        ] {
            let spot = find_in_pdf(root, "thesis/main.tex", file, line)
                .unwrap()
                .unwrap_or_else(|| panic!("{file}:{line} was not found"));
            assert_eq!(spot.page, page, "{file}:{line}");
            let (x, y) = (spot.left + 50.0, spot.top + spot.height / 2.0);
            let source = find_source(root, "thesis/main.tex", page, x, y).unwrap();
            let expected = SourceLine {
                file: file.into(),
                line,
            };
            assert_eq!(source, Some(expected));
        }
    }

    #[test]
    fn finds_the_way_there_and_back_with_every_engine() {
        thread::scope(|scope| {
            for engine in [Engine::Pdflatex, Engine::Xelatex, Engine::Lualatex] {
                scope.spawn(move || {
                    if let Some((_tmp, root)) = project(engine) {
                        check_round_trips(&root);
                    }
                });
            }
        });
    }

    #[test]
    fn still_works_after_the_project_was_moved() {
        let Some((tmp, root)) = project(Engine::Pdflatex) else {
            return;
        };
        let moved = tmp.path().join("other name");
        fs::rename(root.path(), &moved).unwrap();
        check_round_trips(&ProjectRoot::open(&moved).unwrap());
    }

    #[test]
    fn places_without_a_counterpart_give_nothing() {
        let Some((_tmp, root)) = project(Engine::Pdflatex) else {
            return;
        };
        let main = "thesis/main.tex";
        assert_eq!(find_in_pdf(&root, main, "notes.tex", 1).unwrap(), None);
        assert!(find_in_pdf(&root, main, "../secret.tex", 1).is_err());
        assert_eq!(find_source(&root, main, 99, 200.0, 200.0).unwrap(), None);
        // The table of contents comes from a generated file.
        assert_eq!(find_source(&root, main, 1, 200.0, 260.0).unwrap(), None);
        // A damaged record is not a reason to fail.
        let record = root
            .path()
            .join("build/.last-successful/thesis/main.synctex.gz");
        fs::write(record, "not a compressed file").unwrap();
        assert_eq!(find_in_pdf(&root, main, main, 6).unwrap(), None);
        assert_eq!(find_source(&root, main, 4, 200.0, 300.0).unwrap(), None);
    }

    #[test]
    fn without_a_pdf_there_is_a_clear_message() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("main.tex"), "").unwrap();
        let root = ProjectRoot::open(tmp.path()).unwrap();
        let error = find_in_pdf(&root, "main.tex", "main.tex", 1).unwrap_err();
        assert!(error.to_string().contains("no PDF yet"));
    }
}
