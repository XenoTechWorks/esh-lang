//! Projects (`esh.toml`), dependencies (local paths and git/GitHub), and
//! `esh.lock`, which pins git dependencies to exact commits.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::output::status;
use super::{CliError, CliResult};
use crate::toml::{self, Table, Value};

pub const MANIFEST: &str = "esh.toml";
pub const LOCKFILE: &str = "esh.lock";

/// `[A-Za-z_][A-Za-z0-9_-]*`
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn read_text(path: &Path) -> CliResult<String> {
    std::fs::read_to_string(path).map_err(|e| CliError(format!("cannot read {}: {}", path.display(), e)))
}

pub fn write_text(path: &Path, text: &str) -> CliResult<()> {
    std::fs::write(path, text).map_err(|e| CliError(format!("cannot write {}: {}", path.display(), e)))
}

pub fn parse_toml(path: &Path) -> CliResult<Table> {
    toml::parse(&read_text(path)?, &path.display().to_string()).map_err(CliError)
}

/// Canonical when the path exists, else absolute.
pub fn resolve(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Dependency {
    Path(String),
    Git { url: String, reference: Option<String> },
}

fn github_target_ok(target: &str) -> bool {
    let part = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    matches!(target.split_once('/'), Some((owner, repo)) if part(owner) && part(repo))
}

/// Normalize a `[dependencies]` entry:
/// `"../shapes"`, `"github:user/repo"`, `"github:user/repo@v1.2"`,
/// `{ path = "..." }`, or `{ git = "<url>" | github = "user/repo", tag/branch/rev = "..." }`.
pub fn parse_dependency(name: &str, spec: &Value) -> CliResult<Dependency> {
    match spec {
        Value::Str(text) => {
            if let Some(rest) = text.strip_prefix("github:") {
                let (target, reference) = match rest.split_once('@') {
                    Some((target, reference)) => (target, Some(reference.to_string()).filter(|r| !r.is_empty())),
                    None => (rest, None),
                };
                if !github_target_ok(target) {
                    return Err(CliError(format!(
                        "dependency {:?}: expected github:owner/repo[@ref], found {:?}",
                        name, text
                    )));
                }
                return Ok(Dependency::Git { url: format!("https://github.com/{}.git", target), reference });
            }
            Ok(Dependency::Path(text.clone()))
        }
        Value::Table(table) => {
            if let Some(path) = table.get("path") {
                return Ok(Dependency::Path(path.to_string()));
            }
            let mut url = table.str("git").map(str::to_string);
            if let Some(github) = table.get("github") {
                url = Some(format!("https://github.com/{}.git", github));
            }
            if let Some(url) = url {
                let refs: Vec<String> =
                    ["tag", "branch", "rev"].iter().filter_map(|key| table.get(key)).map(|v| v.to_string()).collect();
                if refs.len() > 1 {
                    return Err(CliError(format!("dependency {:?}: use only one of tag, branch, or rev", name)));
                }
                return Ok(Dependency::Git { url, reference: refs.into_iter().next() });
            }
            Err(bad_dependency(name))
        }
        _ => Err(bad_dependency(name)),
    }
}

fn bad_dependency(name: &str) -> CliError {
    CliError(format!("dependency {:?}: use a path, \"github:owner/repo@ref\", or {{ git = \"<url>\" }}", name))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Bin,
    Lib,
}

pub struct Project {
    pub root: PathBuf,
    pub name: String,
    pub version: String,
    pub kind: Kind,
    pub entry: Option<PathBuf>,
    pub freestanding: bool,
    pub cflags: Vec<String>,
    pub links: Vec<String>,
    pub own_paths: Vec<PathBuf>,
    pub dependencies: Vec<(String, Dependency)>,
    paths: RefCell<Option<Vec<PathBuf>>>,
}

fn string_list(table: Option<&Table>, key: &str) -> CliResult<Vec<String>> {
    match table.and_then(|t| t.get(key)) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => Ok(items.iter().map(|v| v.to_string()).collect()),
        Some(_) => Err(CliError(format!("{}: build.{} must be a list", MANIFEST, key))),
    }
}

impl Project {
    pub fn load(root: &Path) -> CliResult<Project> {
        let data = parse_toml(&root.join(MANIFEST))?;
        let package = data.table("package");
        let build = data.table("build");
        let text = |key: &str| package.and_then(|p| p.get(key)).map(|v| v.to_string());
        let name = text("name").filter(|n| !n.is_empty()).unwrap_or_else(|| {
            root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        });
        if !valid_name(&name) {
            return Err(CliError(format!("{}: invalid package name {:?}", MANIFEST, name)));
        }
        let kind = match text("kind").as_deref() {
            None | Some("bin") => Kind::Bin,
            Some("lib") => Kind::Lib,
            Some(_) => return Err(CliError(format!("{}: package kind must be \"bin\" or \"lib\"", MANIFEST))),
        };
        let entry = text("entry").or_else(|| (kind == Kind::Bin).then(|| "src/main.esh".to_string()));
        let freestanding = matches!(build.and_then(|b| b.get("freestanding")), Some(Value::Bool(true)));
        let mut own_paths = vec![root.join("src")];
        own_paths.extend(string_list(build, "paths")?.iter().map(|p| root.join(p)));
        let mut dependencies = Vec::new();
        if let Some(table) = data.table("dependencies") {
            for (name, spec) in &table.0 {
                dependencies.push((name.clone(), parse_dependency(name, spec)?));
            }
        }
        Ok(Project {
            root: root.to_path_buf(),
            name,
            version: text("version").unwrap_or_else(|| "0.1.0".into()),
            kind,
            entry: entry.map(|e| root.join(e)),
            freestanding,
            cflags: string_list(build, "cflags")?,
            links: string_list(build, "links")?,
            own_paths,
            dependencies,
            paths: RefCell::new(None),
        })
    }

    /// Package roots: this project plus every dependency (fetched on demand).
    pub fn paths(&self) -> CliResult<Vec<PathBuf>> {
        if let Some(paths) = self.paths.borrow().as_ref() {
            return Ok(paths.clone());
        }
        let paths = resolve_dependencies(self, false)?;
        *self.paths.borrow_mut() = Some(paths.clone());
        Ok(paths)
    }

    pub fn target(&self) -> PathBuf {
        self.root.join("target")
    }

    /// Every `src/**/*.esh`, sorted.
    pub fn sources(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        walk_esh(&self.root.join("src"), &mut found);
        found.sort();
        found
    }
}

pub fn walk_esh(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_esh(&path, found);
        } else if path.extension().is_some_and(|e| e == "esh") {
            found.push(path);
        }
    }
}

pub fn find_project(start: &Path) -> CliResult<Option<Project>> {
    let current = resolve(start);
    for dir in current.ancestors() {
        if dir.join(MANIFEST).exists() {
            return Project::load(dir).map(Some);
        }
    }
    Ok(None)
}

pub fn require_project() -> CliResult<Project> {
    let cwd = std::env::current_dir().map_err(|e| CliError(e.to_string()))?;
    find_project(&cwd)?.ok_or_else(|| {
        CliError(format!(
            "could not find {} in this directory or any parent; create a project with `esh new <name>`",
            MANIFEST
        ))
    })
}

// ----- git ------------------------------------------------------------------

pub fn esh_home() -> PathBuf {
    match std::env::var_os("ESH_HOME") {
        Some(home) => PathBuf::from(home),
        None => home_dir().join(".esh"),
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

pub fn run_git(args: &[&str], cwd: Option<&Path>) -> CliResult<String> {
    if super::which("git").is_none() {
        return Err(CliError("git is required for git dependencies".into()));
    }
    let mut command = Command::new("git");
    command.args(args).stdin(Stdio::null());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let result = command.output().map_err(|e| CliError(format!("cannot run git: {}", e)))?;
    if !result.status.success() {
        return Err(CliError(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_string())
}

fn git_ok(args: &[&str], cwd: &Path) -> Option<String> {
    let result = Command::new("git").args(args).current_dir(cwd).stdin(Stdio::null()).output().ok()?;
    result.status.success().then(|| String::from_utf8_lossy(&result.stdout).trim().to_string())
}

#[derive(Debug, Clone)]
pub struct LockEntry {
    pub url: String,
    pub reference: Option<String>,
    pub commit: String,
}

fn read_lock(project: &Project) -> CliResult<Vec<(String, LockEntry)>> {
    let path = project.root.join(LOCKFILE);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for (name, value) in parse_toml(&path)?.0 {
        if let Value::Table(table) = value {
            entries.push((
                name,
                LockEntry {
                    url: table.str("url").unwrap_or_default().to_string(),
                    reference: table.str("ref").filter(|r| !r.is_empty()).map(str::to_string),
                    commit: table.str("commit").unwrap_or_default().to_string(),
                },
            ));
        }
    }
    Ok(entries)
}

fn write_lock(project: &Project, entries: &mut [(String, LockEntry)]) -> CliResult<()> {
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut lines = vec!["# Generated by esh. Pins git dependencies to exact commits; commit this file.".to_string(), String::new()];
    for (name, entry) in entries.iter() {
        lines.push(format!("[{}]", name));
        lines.push(format!("url = {}", toml::quote(&entry.url)));
        lines.push(format!("ref = {}", toml::quote(entry.reference.as_deref().unwrap_or(""))));
        lines.push(format!("commit = {}", toml::quote(&entry.commit)));
        lines.push(String::new());
    }
    let text = lines.join("\n");
    let path = project.root.join(LOCKFILE);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        write_text(&path, &text)?;
    }
    Ok(())
}

/// Check out a git dependency into the shared cache; return (directory, commit).
fn fetch_git(name: &str, url: &str, reference: Option<&str>, locked: Option<&LockEntry>, update: bool) -> CliResult<(PathBuf, String)> {
    let key = &crate::sha1::hex(url.as_bytes())[..12];
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "_.-".contains(c) { c } else { '_' }).collect();
    let cache = esh_home().join("git").join(format!("{}-{}", safe, key));
    let pinned = locked
        .filter(|entry| !update && entry.url == url && entry.reference.as_deref() == reference && !entry.commit.is_empty())
        .map(|entry| entry.commit.clone());
    let cache_text = cache.to_string_lossy().into_owned();
    if !cache.join(".git").exists() {
        status("Cloning", &format!("{} ({})", name, url));
        if let Some(parent) = cache.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CliError(format!("cannot create {}: {}", parent.display(), e)))?;
        }
        run_git(&["clone", "--quiet", url, &cache_text], None)?;
    } else if let Some(commit) = &pinned {
        if git_ok(&["cat-file", "-e", &format!("{}^{{commit}}", commit)], &cache).is_none() {
            run_git(&["fetch", "--quiet", "--tags", "origin"], Some(&cache))?;
        }
    } else {
        status("Fetching", &format!("{} ({})", name, url));
        run_git(&["fetch", "--quiet", "--tags", "--force", "origin"], Some(&cache))?;
    }
    let commit = match (&pinned, reference) {
        (Some(commit), _) => commit.clone(),
        (None, None) => run_git(&["rev-parse", "origin/HEAD"], Some(&cache))?,
        (None, Some(reference)) => [format!("refs/tags/{}", reference), format!("origin/{}", reference), reference.to_string()]
            .iter()
            .find_map(|candidate| git_ok(&["rev-parse", "--verify", "--quiet", &format!("{}^{{commit}}", candidate)], &cache))
            .ok_or_else(|| CliError(format!("dependency {:?}: no tag, branch, or commit named {:?} in {}", name, reference, url)))?,
    };
    if run_git(&["rev-parse", "HEAD"], Some(&cache))? != commit {
        run_git(&["checkout", "--quiet", "--detach", &commit], Some(&cache))?;
    }
    Ok((cache, commit))
}

/// Package roots for the project and every transitive dependency.
pub fn resolve_dependencies(project: &Project, update: bool) -> CliResult<Vec<PathBuf>> {
    struct State {
        lock: Vec<(String, LockEntry)>,
        entries: Vec<(String, LockEntry)>,
        paths: Vec<PathBuf>,
        seen: Vec<PathBuf>,
        update: bool,
    }
    fn visit(owner: &Project, state: &mut State) -> CliResult<()> {
        for (name, dependency) in &owner.dependencies {
            let directory = match dependency {
                Dependency::Path(path) => resolve(&owner.root.join(path)),
                Dependency::Git { url, reference } => {
                    let locked = state.lock.iter().find(|(n, _)| n == name).map(|(_, e)| e.clone());
                    let (directory, commit) = fetch_git(name, url, reference.as_deref(), locked.as_ref(), state.update)?;
                    state.entries.retain(|(n, _)| n != name);
                    state.entries.push((name.clone(), LockEntry { url: url.clone(), reference: reference.clone(), commit }));
                    directory
                }
            };
            if !directory.join(MANIFEST).exists() {
                return Err(CliError(format!("dependency {:?}: no {} in {}", name, MANIFEST, directory.display())));
            }
            if state.seen.contains(&directory) {
                continue;
            }
            state.seen.push(directory.clone());
            let child = Project::load(&directory)?;
            for path in &child.own_paths {
                if !state.paths.contains(path) {
                    state.paths.push(path.clone());
                }
            }
            visit(&child, state)?;
        }
        Ok(())
    }
    let mut state = State {
        lock: read_lock(project)?,
        entries: Vec::new(),
        paths: project.own_paths.clone(),
        seen: vec![resolve(&project.root)],
        update,
    };
    visit(project, &mut state)?;
    if !state.entries.is_empty() || project.root.join(LOCKFILE).exists() {
        write_lock(project, &mut state.entries)?;
    }
    Ok(state.paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_forms() {
        let git = |url: &str, r: Option<&str>| Dependency::Git { url: url.into(), reference: r.map(Into::into) };
        assert_eq!(parse_dependency("a", &Value::Str("../a".into())).unwrap(), Dependency::Path("../a".into()));
        assert_eq!(
            parse_dependency("a", &Value::Str("github:o/r@v1".into())).unwrap(),
            git("https://github.com/o/r.git", Some("v1"))
        );
        assert!(parse_dependency("a", &Value::Str("github:bad".into())).is_err());
        let table = toml::parse("[d]\nx = { git = \"u\", tag = \"t\", rev = \"r\" }\n", "f").unwrap();
        let spec = table.table("d").unwrap().get("x").unwrap();
        assert!(parse_dependency("x", spec).unwrap_err().0.contains("only one of"));
    }

    #[test]
    fn names() {
        assert!(valid_name("hello-world_2"));
        assert!(!valid_name("2x"));
        assert!(!valid_name("a b"));
        assert!(!valid_name(""));
    }
}
