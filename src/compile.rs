//! Runs `latexmk` for the open project. Programs are always started directly with a list of
//! arguments, never through a shell.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, kill_process_group};

use crate::error::{AppError, Result};
use crate::files::{BUILD_DIR, Entry, EntryKind, list_tree, replace_file};
use crate::paths::ProjectRoot;
use crate::problems::{Problem, Severity, find_problems};
use crate::program;
use crate::project::{Engine, is_tex};
use crate::snap;
use crate::state::lock;

/// Folder inside `build/` that keeps the results of the last compile without errors.
/// The compiler overwrites its own output even when it fails.
const LAST_GOOD: &str = ".last-successful";
/// Present in `build/` while a compile runs. If it is still there at the next one, the last
/// compile was cut off and may have left half-written files behind.
const UNFINISHED: &str = concat!(".", env!("CARGO_PKG_NAME"), "-unfinished");
/// Set for every process of a compile, so that all of them can be found again.
const JOB_VARIABLE: &str = "LATEX_EDITOR_COMPILE_JOB";
static JOBS: AtomicU64 = AtomicU64::new(1);
const POLL: Duration = Duration::from_millis(30);
/// How much of the compiler's own output is kept, counted from the end.
const OUTPUT_LIMIT: usize = 64 * 1024;
/// How much of a log is read. Only a document that runs wild writes more.
const LOG_LIMIT: u64 = 20 * 1024 * 1024;
/// TeX breaks the lines of its log after 79 characters, even inside file names. BibTeX reads the
/// same setting, and refuses to start if it is much larger than this.
const LOG_LAYOUT: [(&str, &str); 3] = [
    ("max_print_line", "10000"),
    ("error_line", "254"),
    ("half_error_line", "238"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub main_file: String,
    pub engine: Engine,
    pub shell_escape: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed {
        /// What the compiler printed last. Useful when there is no log.
        output: String,
    },
    Stopped,
    MissingTools {
        tools: Vec<&'static str>,
        install: Vec<InstallCommand>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallCommand {
    pub system: &'static str,
    pub command: String,
}

#[derive(Debug)]
pub struct CompileResult {
    pub outcome: Outcome,
    /// What the logs complain about. Also filled in when there is a PDF.
    pub problems: Vec<Problem>,
    pub seconds: f64,
}

#[derive(Default)]
enum Slot {
    #[default]
    Idle,
    /// A compile was accepted but its process hasn't started yet.
    Starting,
    /// Stop was pressed before the process started.
    Cancelled,
    Running(Child, String),
    Stopping(Child),
}

/// Runs at most one compile at a time and can stop it from another thread.
#[derive(Default)]
pub struct Compiler {
    slot: Mutex<Slot>,
    /// The previous job of this session, if it succeeded.
    last_success: Mutex<Option<(PathBuf, Job)>>,
}

impl Compiler {
    pub fn run(&self, root: &ProjectRoot, job: &Job) -> Result<CompileResult> {
        let started = Instant::now();
        {
            let mut slot = lock(&self.slot);
            if !matches!(*slot, Slot::Idle) {
                return Err(AppError::Compile("A compile is already running.".into()));
            }
            *slot = Slot::Starting;
        }
        let outcome = self.run_in_slot(root, job);
        *lock(&self.slot) = Slot::Idle;
        let (outcome, problems) = outcome?;
        Ok(CompileResult {
            outcome,
            problems,
            seconds: started.elapsed().as_secs_f64(),
        })
    }

    fn run_in_slot(&self, root: &ProjectRoot, job: &Job) -> Result<(Outcome, Vec<Problem>)> {
        if let Some(missing) = missing_tools(job.engine, |tool| find_program(tool).is_some()) {
            return Ok((missing, Vec::new()));
        }
        let main = root.resolve_existing(&job.main_file)?;
        if !main.is_file() {
            return Err(AppError::NotAFile(job.main_file.clone()));
        }
        let paths = Paths::prepare(root, &job.main_file)?;

        // Another window may have the same project open. The lock ends with this process.
        let build_lock =
            File::open(&paths.build).map_err(|e| AppError::io("open the build folder", e))?;
        match build_lock.try_lock() {
            Err(fs::TryLockError::WouldBlock) => {
                return Err(AppError::Compile(
                    "This project is already being compiled in another window.".into(),
                ));
            }
            // Some network filesystems can't lock. That is no reason to refuse to compile.
            Err(fs::TryLockError::Error(_)) | Ok(()) => {}
        }

        let marker = paths.build.join(UNFINISHED);
        let this = (root.path().to_path_buf(), job.clone());
        let mode = if fs::symlink_metadata(&marker).is_ok() {
            Mode::CleanFirst
        } else if lock(&self.last_success).take().as_ref() == Some(&this) {
            Mode::WhenNeeded
        } else {
            Mode::Force
        };
        replace_file(&marker, b"", None)
            .map_err(|e| AppError::io("write to the build folder", e))?;

        let mut ended = self.compile_once(root, &paths, job, mode)?;
        // latexmk can also trip over files from before, such as those of a bibliography that the
        // document no longer has. With no mistake to be found, that is the likely cause.
        if mode != Mode::CleanFirst
            && let Some((Outcome::Failed { .. }, problems)) = &ended
            && !problems.iter().any(|p| p.severity == Severity::Error)
        {
            ended = self.compile_once(root, &paths, job, Mode::CleanFirst)?;
        }
        let Some((outcome, problems)) = ended else {
            // The marker stays, so the next compile starts clean.
            return Ok((Outcome::Stopped, Vec::new()));
        };
        fs::remove_file(&marker).map_err(|e| AppError::io("write to the build folder", e))?;

        if outcome == Outcome::Succeeded {
            paths.keep_results()?;
            *lock(&self.last_success) = Some(this);
        }
        Ok((outcome, problems))
    }

    /// Returns nothing when the compile was stopped.
    fn compile_once(
        &self,
        root: &ProjectRoot,
        paths: &Paths,
        job: &Job,
        mode: Mode,
    ) -> Result<Option<(Outcome, Vec<Problem>)>> {
        let (Some(status), output) = self.spawn_and_wait(paths, job, mode)? else {
            return Ok(None);
        };
        let outcome = if status.success() && paths.output("pdf").is_file() {
            Outcome::Succeeded
        } else {
            Outcome::Failed { output }
        };
        Ok(Some((outcome, paths.problems(root, &job.main_file))))
    }

    /// Returns no exit status when the compile was stopped.
    fn spawn_and_wait(
        &self,
        paths: &Paths,
        job: &Job,
        mode: Mode,
    ) -> Result<(Option<ExitStatus>, String)> {
        let failed = |e| AppError::io("start latexmk", e);
        let (reader, writer) = std::io::pipe().map_err(failed)?;
        let job_id = format!(
            "{}-{}",
            std::process::id(),
            JOBS.fetch_add(1, Ordering::Relaxed)
        );
        let marker = format!("{JOB_VARIABLE}={job_id}");
        let mut command = program::installed("latexmk");
        command
            .env(JOB_VARIABLE, job_id)
            .envs(LOG_LAYOUT)
            .args(arguments(paths, job, mode))
            .current_dir(&paths.folder)
            .stdin(Stdio::null())
            .stdout(writer.try_clone().map_err(failed)?)
            .stderr(writer)
            // Its own process group, so that everything it starts can be stopped with it.
            .process_group(0);
        {
            let mut slot = lock(&self.slot);
            // Stop may have been pressed before there was anything to stop.
            if !matches!(*slot, Slot::Starting) {
                return Ok((None, String::new()));
            }
            *slot = Slot::Running(command.spawn().map_err(failed)?, marker);
        }
        drop(command); // Closes our copies of the pipe, so that reading can end.
        let output = collect_output(reader);

        let status = loop {
            {
                let mut slot = lock(&self.slot);
                // Waiting under the lock means `stop` can never signal a process ID that has
                // already been released and reused by something else.
                match &mut *slot {
                    Slot::Running(child, _) => {
                        if let Some(status) = child.try_wait().map_err(failed)? {
                            *slot = Slot::Starting;
                            break Some(status);
                        }
                    }
                    Slot::Stopping(child) => {
                        if child.try_wait().map_err(failed)?.is_some() {
                            *slot = Slot::Starting;
                            break None;
                        }
                    }
                    Slot::Idle | Slot::Starting | Slot::Cancelled => break None,
                }
            }
            thread::sleep(POLL);
        };
        // Normally the output has ended by now. Don't wait for a stray background process.
        let deadline = Instant::now() + Duration::from_millis(500);
        while Arc::strong_count(&output) > 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let text = String::from_utf8_lossy(&lock(&output)).into_owned();
        Ok((status, text))
    }

    /// Stops the running compile, including everything it started.
    pub fn stop(&self) {
        let mut slot = lock(&self.slot);
        *slot = match std::mem::take(&mut *slot) {
            Slot::Running(child, marker) => {
                kill_tree(&child, &marker);
                Slot::Stopping(child)
            }
            Slot::Starting => Slot::Cancelled,
            other => other,
        };
    }
}

fn kill_tree(child: &Child, marker: &str) {
    let leader = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    // Once the leader is gone, nothing tells any more that these came from it.
    let family = leader.map(descendants).unwrap_or_default();
    // Errors below mean that a process has already ended.
    if let Some(leader) = leader {
        let _ = kill_process_group(leader, Signal::KILL);
    }
    for pid in family {
        let _ = kill_process(pid, Signal::KILL);
    }
    // A program run through shell escape may have detached itself, leaving both the group and
    // the family tree. Everything still carries the job's environment, so look for that, where the
    // system lets us: a snap may not read it. More than one pass catches processes that were being
    // started during the first.
    for _ in 0..5 {
        let strays = processes_with(marker);
        if strays.is_empty() {
            break;
        }
        for pid in strays {
            let _ = kill_process(pid, Signal::KILL);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Everything that the process has started and that is still connected to it.
fn descendants(leader: Pid) -> Vec<Pid> {
    let all: Vec<(Pid, Pid)> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = Pid::from_raw(entry.file_name().to_str()?.parse().ok()?)?;
            let stat = fs::read(entry.path().join("stat")).ok()?;
            Some((pid, parent_in(&String::from_utf8_lossy(&stat))?))
        })
        .collect();
    let mut found = vec![leader];
    let mut next = 0;
    while let Some(&parent) = found.get(next) {
        for (pid, its_parent) in &all {
            if *its_parent == parent && !found.contains(pid) {
                found.push(*pid);
            }
        }
        next += 1;
    }
    found.split_off(1)
}

/// Reads `/proc/<pid>/stat`: the number, the name in parentheses, the state, then the parent. The
/// name can have spaces and parentheses in it too.
fn parent_in(stat: &str) -> Option<Pid> {
    let (_, after_name) = stat.rsplit_once(')')?;
    Pid::from_raw(after_name.split_whitespace().nth(1)?.parse().ok()?)
}

fn processes_with(marker: &str) -> Vec<Pid> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = Pid::from_raw(entry.file_name().to_str()?.parse().ok()?)?;
            // Only the user's own processes are readable, which is exactly what is needed.
            let environment = fs::read(entry.path().join("environ")).ok()?;
            environment
                .split(|byte| *byte == 0)
                .any(|variable| variable == marker.as_bytes())
                .then_some(pid)
        })
        .collect()
}

/// Reads in the background, so a chatty compiler never blocks on a full pipe.
fn collect_output(mut reader: impl Read + Send + 'static) -> Arc<Mutex<Vec<u8>>> {
    let output = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&output);
    thread::spawn(move || {
        let mut buffer = [0; 8192];
        while let Ok(count @ 1..) = reader.read(&mut buffer) {
            let mut kept = lock(&sink);
            kept.extend_from_slice(&buffer[..count]);
            if kept.len() > 2 * OUTPUT_LIMIT {
                let excess = kept.len() - OUTPUT_LIMIT;
                kept.drain(..excess);
            }
        }
    });
    output
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Nothing about the job changed, so latexmk can decide whether there is work to do.
    WhenNeeded,
    /// Run even if no file changed: latexmk doesn't notice changed options, and it refuses to
    /// retry after a failure.
    Force,
    /// Throw away what an interrupted compile left behind. A half-written .aux file would
    /// otherwise make the next compile fail as well.
    CleanFirst,
}

fn arguments(paths: &Paths, job: &Job, mode: Mode) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    if job.shell_escape {
        args.push("-shell-escape".into());
    } else {
        // A project's .latexmkrc is a program in its own right, so it needs the same consent.
        args.push("-norc".into());
        args.push("-no-shell-escape".into());
    }
    args.push(
        match job.engine {
            Engine::Pdflatex => "-pdf",
            Engine::Xelatex => "-pdfxe",
            Engine::Lualatex => "-pdflua",
        }
        .into(),
    );
    match mode {
        Mode::WhenNeeded => {}
        // After a failure latexmk starts with the bibliography. If that fails because of what
        // the failure left behind, only `-f` makes it go on to run LaTeX again.
        Mode::Force => args.extend(["-g".into(), "-f".into()]),
        Mode::CleanFirst => args.push("-gg".into()),
    }
    for option in ["-synctex=1", "-interaction=nonstopmode", "-file-line-error"] {
        args.push(option.into());
    }
    let mut out = OsString::from("-outdir=");
    out.push(&paths.build_from_folder);
    args.push(out);
    // A name that starts with a dash would be taken for an option.
    let mut name = OsString::new();
    if paths.name.starts_with('-') {
        name.push("./");
    }
    name.push(&paths.name);
    args.push(name);
    args
}

/// Where a job reads from and writes to.
#[derive(Debug)]
struct Paths {
    /// Folder of the main file. `\include` and similar commands are relative to it.
    folder: PathBuf,
    /// File name of the main file.
    name: String,
    build: PathBuf,
    /// The build folder as seen from `folder`. TeX tools refuse to write to absolute paths.
    build_from_folder: PathBuf,
    last_good: PathBuf,
}

impl Paths {
    fn locate(root: &ProjectRoot, main_file: &str) -> Result<Self> {
        // The parent folder is resolved, but the name is kept even if it is a link.
        let main = root.resolve_entry(main_file)?;
        let folder = main
            .parent()
            .ok_or_else(|| AppError::InvalidPath(main_file.to_owned()))?
            .to_path_buf();
        let name = main
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| AppError::InvalidPath(main_file.to_owned()))?
            .to_owned();
        let inside = folder
            .strip_prefix(root.path())
            .map_err(|_| AppError::OutsideProject(main_file.to_owned()))?;
        let build = root.path().join(BUILD_DIR);
        Ok(Self {
            build_from_folder: inside
                .components()
                .map(|_| "..")
                .chain([BUILD_DIR])
                .collect(),
            last_good: build.join(LAST_GOOD).join(inside),
            folder,
            name,
            build,
        })
    }

    /// Creates the build folder, with the subfolders that `\include` needs inside it: TeX
    /// writes `chapters/one.aux` but doesn't create `chapters`.
    fn prepare(root: &ProjectRoot, main_file: &str) -> Result<Self> {
        let paths = Self::locate(root, main_file)?;
        create_folder_inside(root, &paths.build)?;
        let mut folders = Vec::new();
        tex_folders(&list_tree(root)?.entries, &mut folders);
        for relative in folders {
            let Ok(real) = root.resolve_existing(&relative) else {
                continue;
            };
            // Keep the name the document uses, which differs from the real one behind a link.
            let shown = root.path().join(&relative);
            for source in [real, shown] {
                if let Ok(below_main) = source.strip_prefix(&paths.folder) {
                    create_folder_inside(root, &paths.build.join(below_main))?;
                }
            }
        }
        Ok(paths)
    }

    fn stem(&self) -> &str {
        self.name
            .rsplit_once('.')
            .map_or(&self.name, |(stem, _)| stem)
    }

    fn output(&self, extension: &str) -> PathBuf {
        self.build.join(format!("{}.{extension}", self.stem()))
    }

    fn good(&self, extension: &str) -> PathBuf {
        self.last_good.join(format!("{}.{extension}", self.stem()))
    }

    /// Reads the logs of the compile that just ended.
    fn problems(&self, root: &ProjectRoot, main_file: &str) -> Vec<Problem> {
        // Without a log there is nothing to list. The compiler's output is shown instead.
        let read = |extension| read_log_file(root, &self.output(extension)).ok().flatten();
        let Some(log) = read("log") else {
            return Vec::new();
        };
        // The bibliography's log stays behind after a document stops having one.
        let has_bibliography = log.contains(&format!("{}.bbl", self.stem()));
        let bibliography = has_bibliography.then(|| read("blg")).flatten();
        let mut problems = find_problems(root, main_file, &log, bibliography.as_deref());
        if snap::inside() {
            for problem in &mut problems {
                if let Some(message) = snap::explain_missing_package(&problem.message) {
                    problem.message = message;
                }
            }
        }
        problems
    }

    fn keep_results(&self) -> Result<()> {
        let failed = |e| AppError::io("keep a copy of the finished PDF", e);
        fs::create_dir_all(&self.last_good).map_err(failed)?;
        for extension in ["synctex.gz", "pdf"] {
            let source = self.output(extension);
            if source.is_file() {
                let bytes = fs::read(&source).map_err(failed)?;
                replace_file(&self.good(extension), &bytes, None).map_err(failed)?;
            }
        }
        Ok(())
    }
}

/// Collects the folders that contain LaTeX sources. Others, such as image folders, aren't
/// needed in the build folder.
fn tex_folders(entries: &[Entry], folders: &mut Vec<String>) {
    for entry in entries {
        if entry.kind == EntryKind::Folder && !entry.is_build {
            if entry
                .children
                .iter()
                .any(|child| child.kind == EntryKind::File && is_tex(&child.name))
            {
                folders.push(entry.path.clone());
            }
            tex_folders(&entry.children, folders);
        }
    }
}

/// Creates a folder and its parents one by one, refusing to follow a link out of the project.
fn create_folder_inside(root: &ProjectRoot, folder: &Path) -> Result<()> {
    let relative = folder
        .strip_prefix(root.path())
        .map_err(|_| AppError::OutsideProject(folder.display().to_string()))?;
    let mut shown = String::new();
    for part in relative.components() {
        if !shown.is_empty() {
            shown.push('/');
        }
        shown.push_str(&part.as_os_str().to_string_lossy());
        match root.resolve_existing(&shown) {
            Ok(existing) if existing.is_dir() => {}
            Ok(_) => {
                return Err(AppError::Compile(format!(
                    "“{shown}” is in the way: compiling needs a folder with that name."
                )));
            }
            Err(AppError::NotFound(_)) => {
                fs::create_dir(root.path().join(&shown))
                    .map_err(|e| AppError::io(format!("create “{shown}”"), e))?;
            }
            Err(other) => return Err(other),
        }
    }
    Ok(())
}

/// Finds the PDF from the last compile without errors. It is resolved like any other project
/// file, so a link planted in the build folder can't expose something outside the project.
pub fn last_good_pdf(root: &ProjectRoot, main_file: &str) -> Result<Option<PathBuf>> {
    last_good(root, main_file, "pdf")
}

/// Finds a file that was kept from the last compile without errors.
pub fn last_good(root: &ProjectRoot, main_file: &str, extension: &str) -> Result<Option<PathBuf>> {
    let path = Paths::locate(root, main_file)?.good(extension);
    let relative = path
        .strip_prefix(root.path())
        .map_err(|_| AppError::OutsideProject(main_file.to_owned()))?;
    match root.resolve_existing(&relative.to_string_lossy()) {
        Ok(path) => Ok(Some(path)),
        Err(AppError::NotFound(_)) => Ok(None),
        Err(other) => Err(other),
    }
}

/// The compiler's log as text, or `None` if there is none.
pub fn read_log(root: &ProjectRoot, main_file: &str) -> Result<Option<String>> {
    read_log_file(root, &Paths::locate(root, main_file)?.output("log"))
}

/// Like the PDF, a log is resolved again because it could be a link out of the project.
fn read_log_file(root: &ProjectRoot, path: &Path) -> Result<Option<String>> {
    let shown = path.strip_prefix(root.path()).unwrap_or(path);
    let real = match root.resolve_existing(&shown.to_string_lossy()) {
        Ok(real) => real,
        Err(AppError::NotFound(_)) => return Ok(None),
        Err(other) => return Err(other),
    };
    if !real.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(&real)
        .and_then(|file| file.take(LOG_LIMIT).read_to_end(&mut bytes))
        .map_err(|e| AppError::io("read the log", e))?;
    // TeX can cut a character in half, so the text isn't always valid.
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

pub fn find_program(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join(name))
        .find(|path| {
            fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

fn missing_tools(engine: Engine, installed: impl Fn(&str) -> bool) -> Option<Outcome> {
    // Package names for Debian/Ubuntu, Fedora and Arch.
    let latexmk = ("latexmk", ["latexmk", "latexmk", "texlive-binextra"]);
    let engine = match engine {
        Engine::Pdflatex => (
            "pdflatex",
            [
                "texlive-latex-recommended",
                "texlive-collection-latexrecommended",
                "texlive-latexrecommended",
            ],
        ),
        Engine::Xelatex => (
            "xelatex",
            ["texlive-xetex", "texlive-collection-xetex", "texlive-xetex"],
        ),
        Engine::Lualatex => (
            "lualatex",
            [
                "texlive-luatex",
                "texlive-collection-luatex",
                "texlive-luatex",
            ],
        ),
    };
    let missing: Vec<_> = [latexmk, engine]
        .into_iter()
        .filter(|(tool, _)| !installed(tool))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let install = [
        ("Debian or Ubuntu", "sudo apt install"),
        ("Fedora", "sudo dnf install"),
        ("Arch Linux", "sudo pacman -S"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (system, command))| InstallCommand {
        system,
        command: missing
            .iter()
            .fold(command.to_owned(), |line, (_, packages)| {
                format!("{line} {}", packages[index])
            }),
    })
    .collect();
    Some(Outcome::MissingTools {
        tools: missing.iter().map(|(tool, _)| *tool).collect(),
        install,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const SAMPLE: &str = "\\documentclass{report}\n\\begin{document}\n\\include{parts/deep/one}\n\
        See \\ref{ch:one} and \\cite{knuth}.\n\
        \\bibliographystyle{plain}\\bibliography{refs}\n\\end{document}\n";
    const LOOP: &str =
        "\\documentclass{article}\n\\begin{document}\n\\def\\x{\\x}\\x\n\\end{document}\n";

    fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, ProjectRoot) {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("my project");
        fs::create_dir(&folder).unwrap();
        for (path, content) in files {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let root = ProjectRoot::open(&folder).unwrap();
        (tmp, root)
    }

    fn sample(folder: &str) -> (tempfile::TempDir, ProjectRoot) {
        let at = |name: &str| format!("{folder}{name}");
        project(&[
            (&at("main.tex"), SAMPLE),
            (
                &at("parts/deep/one.tex"),
                "\\chapter{One}\\label{ch:one}\nHello",
            ),
            (
                &at("refs.bib"),
                "@book{knuth, title={TeX}, author={Knuth}, year=1984, publisher={AW}}",
            ),
        ])
    }

    fn job(main_file: &str) -> Job {
        Job {
            main_file: main_file.into(),
            engine: Engine::Pdflatex,
            shell_escape: false,
        }
    }

    /// The tests that need LaTeX are skipped on machines without it.
    fn latex(engine: Engine) -> bool {
        let missing = missing_tools(engine, |tool| find_program(tool).is_some()).is_some();
        if missing {
            eprintln!("skipped: LaTeX is not installed");
        }
        !missing
    }

    fn compile(compiler: &Compiler, root: &ProjectRoot, job: &Job) -> Outcome {
        compiler.run(root, job).unwrap().outcome
    }

    #[test]
    fn finds_what_a_process_started() {
        assert_eq!(
            parent_in("42 (a) b (c) S 7 42 42 0").map(Pid::as_raw_nonzero),
            Pid::from_raw(7).map(Pid::as_raw_nonzero)
        );
        assert!(parent_in("42 (kthreadd) S 0 0 0").is_none());

        // The inner one is in a session of its own, so it isn't in the group any more.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "setsid --wait sleep 30; true"])
            .spawn()
            .unwrap();
        let leader = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let name = |pid: &Pid| {
            fs::read_to_string(format!("/proc/{}/comm", pid.as_raw_nonzero())).unwrap_or_default()
        };
        while !descendants(leader).iter().any(|pid| name(pid) == "sleep\n") {
            assert!(Instant::now() < deadline, "the process never showed up");
            thread::sleep(Duration::from_millis(5));
        }
        let family = descendants(leader);
        assert!(!family.contains(&leader));
        for pid in family {
            kill_process(pid, Signal::KILL).unwrap();
        }
        child.wait().unwrap();
    }

    #[test]
    fn arguments_keep_untrusted_projects_contained() {
        let (_tmp, root) = project(&[("-x y.tex", ""), ("sub/a/b.tex", "")]);
        let list = |main: &str, shell_escape| {
            let paths = Paths::locate(&root, main).unwrap();
            let job = Job {
                shell_escape,
                ..job(main)
            };
            arguments(&paths, &job, Mode::Force)
        };
        let args = list("-x y.tex", false);
        assert!(args.contains(&"-norc".into()) && args.contains(&"-no-shell-escape".into()));
        assert_eq!(args.last().unwrap(), "./-x y.tex");
        assert!(args.contains(&"-outdir=build".into()));

        let args = list("sub/a/b.tex", true);
        assert!(!args.contains(&"-norc".into()) && args.contains(&"-shell-escape".into()));
        assert!(args.contains(&"-outdir=../../build".into()));
    }

    #[test]
    fn missing_tools_come_with_install_commands() {
        assert!(missing_tools(Engine::Pdflatex, |_| true).is_none());
        let Some(Outcome::MissingTools { tools, install }) =
            missing_tools(Engine::Xelatex, |tool| tool != "xelatex")
        else {
            panic!("xelatex should be missing");
        };
        assert_eq!(tools, ["xelatex"]);
        let commands: Vec<_> = install.iter().map(|i| i.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "sudo apt install texlive-xetex",
                "sudo dnf install texlive-collection-xetex",
                "sudo pacman -S texlive-xetex",
            ]
        );
    }

    #[test]
    fn a_build_folder_that_leaves_the_project_is_refused() {
        let (tmp, root) = project(&[("main.tex", SAMPLE)]);
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, root.path().join("build")).unwrap();
        assert!(matches!(
            Paths::prepare(&root, "main.tex"),
            Err(AppError::OutsideProject(_))
        ));
        assert!(last_good_pdf(&root, "main.tex").is_ok_and(|pdf| pdf.is_none()));
        fs::create_dir(outside.join(LAST_GOOD)).unwrap();
        fs::write(outside.join(LAST_GOOD).join("main.pdf"), "private").unwrap();
        assert!(last_good_pdf(&root, "main.tex").is_err());
        fs::write(outside.join("main.log"), "private").unwrap();
        assert!(read_log(&root, "main.tex").is_err());
    }

    fn compiles_sample(engine: Engine) {
        if !latex(engine) {
            return;
        }
        for folder in ["", "thesis/"] {
            let (_tmp, root) = sample(folder);
            let main = format!("{folder}main.tex");
            let job = Job {
                engine,
                ..job(&main)
            };
            assert_eq!(
                compile(&Compiler::default(), &root, &job),
                Outcome::Succeeded
            );
            let pdf = last_good_pdf(&root, &main).unwrap().unwrap();
            assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF"));
            assert!(pdf.with_file_name("main.synctex.gz").is_file());
            assert!(root.path().join("build/parts/deep/one.aux").is_file());
            let log = fs::read(root.path().join("build/main.log")).unwrap();
            assert!(!String::from_utf8_lossy(&log).contains("undefined"));
            // Everything generated is inside build/.
            let listed = fs::read_dir(root.path().join(folder)).unwrap().count();
            assert_eq!(listed, if folder.is_empty() { 4 } else { 3 });
        }
    }

    #[test]
    fn compiles_the_sample_with_pdflatex() {
        compiles_sample(Engine::Pdflatex);
    }

    #[test]
    fn compiles_the_sample_with_xelatex() {
        compiles_sample(Engine::Xelatex);
    }

    #[test]
    fn compiles_the_sample_with_lualatex() {
        compiles_sample(Engine::Lualatex);
    }

    #[test]
    fn a_failed_compile_keeps_the_last_good_pdf() {
        if !latex(Engine::Pdflatex) {
            return;
        }
        let (_tmp, root) = sample("");
        let compiler = Compiler::default();
        let main = root.path().join("main.tex");
        assert_eq!(
            compile(&compiler, &root, &job("main.tex")),
            Outcome::Succeeded
        );
        let good = fs::read(last_good_pdf(&root, "main.tex").unwrap().unwrap()).unwrap();

        fs::write(&main, SAMPLE.replace("See", "\\undefined See")).unwrap();
        for _ in 0..2 {
            let result = compiler.run(&root, &job("main.tex")).unwrap();
            assert!(
                matches!(result.outcome, Outcome::Failed { .. }),
                "an undefined command should fail, also when nothing changed since"
            );
            let first = &result.problems[0];
            assert_eq!(first.message, "Undefined control sequence: \\undefined");
            assert_eq!(
                (first.file.as_deref(), first.line),
                (Some("main.tex"), Some(4))
            );
            let log = read_log(&root, "main.tex").unwrap().unwrap();
            assert!(log.contains("Undefined control sequence"));
        }
        let kept = fs::read(last_good_pdf(&root, "main.tex").unwrap().unwrap()).unwrap();
        assert!(kept == good);

        fs::write(&main, SAMPLE).unwrap();
        assert_eq!(
            compile(&compiler, &root, &job("main.tex")),
            Outcome::Succeeded
        );
    }

    #[test]
    fn a_document_compiles_again_once_its_mistakes_are_fixed() {
        if !latex(Engine::Pdflatex) {
            return;
        }
        // BibTeX can't read a name with a space, so it fails too, and would run first next time.
        let broken = SAMPLE.replace("parts/deep/one", "my parts/one") + "%";
        let broken = broken.replace("See", "\\undefined See");
        let (_tmp, root) = sample("");
        fs::create_dir(root.path().join("my parts")).unwrap();
        fs::write(root.path().join("my parts/one.tex"), "\\chapter{One}").unwrap();
        let main = root.path().join("main.tex");
        let compiler = Compiler::default();
        for (text, line) in [(broken.clone(), 4), (format!("% moved\n{broken}"), 5)] {
            fs::write(&main, text).unwrap();
            let result = compiler.run(&root, &job("main.tex")).unwrap();
            assert!(matches!(result.outcome, Outcome::Failed { .. }));
            assert_eq!(result.problems[0].line, Some(line), "the log must be new");
        }
        // Fixed, once with the bibliography and once without.
        let without = "\\documentclass{article}\\begin{document}x\\end{document}";
        for fixed in [SAMPLE, without] {
            fs::write(&main, &broken).unwrap();
            assert_ne!(
                compile(&compiler, &root, &job("main.tex")),
                Outcome::Succeeded
            );
            fs::write(&main, fixed).unwrap();
            assert_eq!(
                compile(&compiler, &root, &job("main.tex")),
                Outcome::Succeeded
            );
        }
    }

    #[test]
    fn lists_problems_of_a_document_that_has_a_pdf() {
        if !latex(Engine::Pdflatex) {
            return;
        }
        // Long enough that TeX would normally break the line of the log in two.
        let folder = "a folder with a rather long name/and another one inside of it";
        let main = "\\documentclass{article}\n\\begin{document}\n\\cite{knuth}\n\
            \\input{FOLDER/part}\n\\bibliographystyle{plain}\\bibliography{refs}\n\\end{document}\n"
            .replace("FOLDER", folder);
        let (_tmp, root) = project(&[
            ("main.tex", &main),
            (&format!("{folder}/part.tex"), "\n\nSee \\ref{nowhere}.\n"),
            (
                "refs.bib",
                "\n@book{knuth, title={TeX}, author={Knuth}, year=1984}\n",
            ),
        ]);
        let result = Compiler::default().run(&root, &job("main.tex")).unwrap();
        assert_eq!(result.outcome, Outcome::Succeeded);
        let found: Vec<_> = result
            .problems
            .iter()
            .map(|p| (p.message.as_str(), p.file.clone().unwrap(), p.line))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "Reference `nowhere' on page 1 undefined.",
                    format!("{folder}/part.tex"),
                    Some(3)
                ),
                (
                    "Bibliography: empty publisher in knuth",
                    "refs.bib".to_owned(),
                    Some(2)
                ),
            ]
        );
    }

    #[test]
    fn documents_cannot_run_programs_without_consent() {
        if !latex(Engine::Pdflatex) {
            return;
        }
        let text = "\\documentclass{article}\\begin{document}x\
            \\immediate\\write18{touch escaped}\\end{document}";
        let (_tmp, root) = project(&[("main.tex", text), (".latexmkrc", "system('touch rc');")]);
        let compiler = Compiler::default();
        let exists = |name: &str| root.path().join(name).exists();
        assert_eq!(
            compile(&compiler, &root, &job("main.tex")),
            Outcome::Succeeded
        );
        assert!(!exists("escaped") && !exists("rc"));

        // Turning the option on takes effect although no file changed.
        let trusted = Job {
            shell_escape: true,
            ..job("main.tex")
        };
        assert_eq!(compile(&compiler, &root, &trusted), Outcome::Succeeded);
        assert!(exists("escaped") && exists("rc"));
    }

    fn processes_in(folder: &Path) -> usize {
        fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter(|p| fs::read_link(p.path().join("cwd")).is_ok_and(|cwd| cwd == folder))
            .count()
    }

    /// Waits until TeX itself is running below latexmk.
    fn wait_for_children(folder: &Path, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while processes_in(folder) < count {
            assert!(Instant::now() < deadline, "the compiler never started");
            thread::sleep(POLL);
        }
    }

    #[test]
    fn stop_ends_every_process_and_the_next_compile_recovers() {
        if !latex(Engine::Pdflatex) {
            return;
        }
        // The endless loop starts after a helper has moved to a session of its own.
        let text = LOOP.replace(
            "\\def",
            "\\immediate\\write18{setsid sleep 300 >/dev/null 2>&1 &}\\def",
        );
        let (_tmp, root) = project(&[("main.tex", &text)]);
        let compiler = Compiler::default();
        let trusted = Job {
            shell_escape: true,
            ..job("main.tex")
        };
        thread::scope(|scope| {
            let running = scope.spawn(|| compile(&compiler, &root, &trusted));
            wait_for_children(root.path(), 2);
            thread::sleep(Duration::from_millis(400));
            assert!(compiler.run(&root, &trusted).is_err(), "only one at a time");
            compiler.stop();
            assert_eq!(running.join().unwrap(), Outcome::Stopped);
        });
        thread::sleep(Duration::from_millis(200));
        assert_eq!(processes_in(root.path()), 0);

        // What a compile that was cut off can leave behind.
        fs::write(
            root.path().join("build/main.aux"),
            "\\relax\n\\newlabel{a}{{}{1",
        )
        .unwrap();
        fs::write(
            root.path().join("main.tex"),
            LOOP.replace("\\def\\x{\\x}\\x", "ok"),
        )
        .unwrap();
        assert_eq!(
            compile(&compiler, &root, &job("main.tex")),
            Outcome::Succeeded
        );
    }

    #[test]
    fn two_windows_cannot_compile_the_same_project() {
        if !latex(Engine::Pdflatex) {
            return;
        }
        let (_tmp, root) = project(&[("main.tex", LOOP)]);
        let (first, second) = (Compiler::default(), Compiler::default());
        thread::scope(|scope| {
            let running = scope.spawn(|| compile(&first, &root, &job("main.tex")));
            wait_for_children(root.path(), 2);
            let refused = second.run(&root, &job("main.tex"));
            first.stop();
            assert!(matches!(refused, Err(AppError::Compile(_))));
            assert_eq!(running.join().unwrap(), Outcome::Stopped);
        });
    }
}
