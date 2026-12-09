use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, bail};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    Plan,
    Research,
    PlanMode,
}

/// A markdown file Claude wrote for this worker: a Graft plan or research report, or a plan-mode plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Doc {
    pub path: PathBuf,
    pub label: String,
    pub kind: DocKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DocRead {
    Missing,
    Unchanged,
    /// `hash` is a string because a 64-bit number loses precision in JavaScript.
    Text {
        text: String,
        hash: String,
    },
}

pub const MAX_DOC_BYTES: u64 = 2 * 1024 * 1024;

const SCAN_DEPTH: usize = 3;

struct Root {
    path: PathBuf,
    canonical: PathBuf,
    kind: DocKind,
}

/// The folders a worker's docs may come from, each checked to exist and canonicalised.
pub struct Roots {
    graft: Vec<Root>,
    plans: Option<PathBuf>,
}

/// A Graft root that resolves anywhere but its own spot in its owner's folder (through a committed
/// `.claude/graft` symlink, say), and a worktree that resolves outside the worker's folder, are
/// dropped, so neither can widen the scan or the reads.
pub fn roots(worker_dir: &Path, worktree_dirs: &[PathBuf], claude_home: Option<&Path>) -> Roots {
    let mut graft = Vec::new();
    let mut add = |owner: &Path, sub: &[&str], kind: DocKind| {
        let Ok(owner_canonical) = owner.canonicalize() else {
            return;
        };
        let path = sub.iter().fold(owner.to_path_buf(), |p, s| p.join(s));
        let expected = sub.iter().fold(owner_canonical, |p, s| p.join(s));
        if let Ok(canonical) = path.canonicalize()
            && same_path(&canonical, &expected)
            && canonical.is_dir()
        {
            graft.push(Root {
                path: normalise(&path),
                canonical,
                kind,
            });
        }
    };
    let worker_canonical = worker_dir.canonicalize().ok();
    let worktrees = worktree_dirs.iter().filter(|dir| {
        worker_canonical.as_deref().is_some_and(|worker| {
            dir.canonicalize()
                .is_ok_and(|dir| strictly_inside(&dir, worker))
        })
    });
    for dir in std::iter::once(worker_dir).chain(worktrees.map(PathBuf::as_path)) {
        add(dir, &[".claude", "graft", "plans"], DocKind::Plan);
        add(dir, &[".claude", "graft", "research"], DocKind::Research);
    }
    add(worker_dir, &[".claude", "plans"], DocKind::Plan);
    Roots {
        graft,
        plans: claude_home.and_then(|home| home.join("plans").canonicalize().ok()),
    }
}

/// The plan file a PostToolUse hook's input wrote with Write or Edit, when the session was in plan
/// mode and the file is a `.md` under `<claude_home>/plans/`, as spelt or once canonicalised.
pub fn plan_file_from_hook(input: &serde_json::Value, claude_home: &Path) -> Option<PathBuf> {
    if input
        .get("hook_event_name")
        .is_some_and(|e| e != "PostToolUse")
        || !matches!(input.get("tool_name")?.as_str()?, "Write" | "Edit")
        || input.get("permission_mode")?.as_str()? != "plan"
    {
        return None;
    }
    let path = Path::new(input.pointer("/tool_input/file_path")?.as_str()?);
    if !is_markdown(path) || has_parent_dir(path) {
        return None;
    }
    let plans = claude_home.join("plans");
    let canonically_inside = || {
        let plans = plans.canonicalize().ok()?;
        let target = path
            .canonicalize()
            .ok()
            .or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))?;
        Some(strictly_inside(&target, &plans))
    };
    (strictly_inside(path, &plans) || (path.is_absolute() && canonically_inside() == Some(true)))
        .then(|| normalise(path))
}

fn strictly_inside(path: &Path, dir: &Path) -> bool {
    let (path, dir) = (folded(path), folded(dir));
    path != dir && path.starts_with(&dir)
}

/// The worker's docs: Graft files found under its roots plus recorded plan files that still exist,
/// de-duplicated and sorted by path.
pub fn list(roots: &Roots, plan_files: &[PathBuf]) -> Vec<Doc> {
    let mut docs = Vec::new();
    for root in &roots.graft {
        scan(root, &root.path, 1, &mut docs);
    }
    docs.extend(
        plan_files
            .iter()
            .filter(|p| check(roots, plan_files, p).ok().flatten().is_some())
            .map(|p| Doc {
                path: normalise(p),
                label: stem(p),
                kind: DocKind::PlanMode,
            }),
    );
    docs.retain(|d| d.path.to_str().is_some());
    docs.sort_by_cached_key(|d| folded(&d.path));
    docs.dedup_by(|a, b| same_path(&a.path, &b.path));
    docs
}

fn scan(root: &Root, dir: &Path, depth: usize, docs: &mut Vec<Doc>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if depth < SCAN_DEPTH {
                scan(root, &path, depth + 1, docs);
            }
        } else if file_type.is_file() && is_markdown(&path) {
            docs.push(Doc {
                label: label(root, &path),
                path,
                kind: root.kind,
            });
        }
    }
}

fn label(root: &Root, path: &Path) -> String {
    let is_report = path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("report.md"));
    match path.parent() {
        Some(folder) if root.kind == DocKind::Research && is_report && folder != root.path => {
            folder
                .file_name()
                .map_or_else(|| stem(path), |name| name.to_string_lossy().into_owned())
        }
        _ => stem(path),
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|c| c == Component::ParentDir)
}

/// Native separators, an upper-case drive letter and no `.` components.
pub fn normalise(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let mut text = if cfg!(windows) {
        text.replace('/', "\\")
    } else {
        text.into_owned()
    };
    if text.as_bytes().get(1) == Some(&b':') {
        text[..1].make_ascii_uppercase();
    }
    Path::new(&text)
        .components()
        .filter(|c| *c != Component::CurDir)
        .collect()
}

/// The form paths are compared in: normalised, and lower-cased on Windows, whose file systems
/// ignore case.
fn folded(path: &Path) -> PathBuf {
    let path = normalise(path);
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    folded(a) == folded(b)
}

/// The file behind `path`, canonicalised, when it is one of the worker's docs; `None` when an
/// authorised path no longer exists. Authorised means a `.md` path under a Graft root or recorded
/// in `plan_files`, whose canonical form is a regular `.md` file inside the canonical form of the
/// root that authorised it: that Graft root, or `<claude_home>/plans` for a recorded one.
pub fn check(roots: &Roots, plan_files: &[PathBuf], path: &Path) -> Result<Option<PathBuf>> {
    let key = folded(path);
    let mut allowed: Vec<&PathBuf> = roots
        .graft
        .iter()
        .filter(|r| key.starts_with(folded(&r.path)) || key.starts_with(folded(&r.canonical)))
        .map(|r| &r.canonical)
        .collect();
    if plan_files.iter().any(|p| folded(p) == key) {
        allowed.extend(&roots.plans);
    }
    if !is_markdown(path) || has_parent_dir(path) || allowed.is_empty() {
        bail!("{} is not one of this worker's docs", path.display());
    }
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let inside = allowed.iter().any(|root| strictly_inside(&canonical, root));
    if !inside || !is_markdown(&canonical) || !canonical.is_file() {
        bail!("{} is not one of this worker's docs", path.display());
    }
    Ok(Some(canonical))
}

/// Reads a doc, or reports it unchanged when its content hash is still `since`.
pub fn read(
    roots: &Roots,
    plan_files: &[PathBuf],
    path: &Path,
    since: Option<&str>,
) -> Result<DocRead> {
    let Some(canonical) = check(roots, plan_files, path)? else {
        return Ok(DocRead::Missing);
    };
    let too_big = || anyhow::anyhow!("{} is over 2 MB", path.display());
    if std::fs::metadata(&canonical)?.len() > MAX_DOC_BYTES {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&canonical)?
        .take(MAX_DOC_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DOC_BYTES {
        return Err(too_big());
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let hash = crate::memory::hash(&text);
    if since == Some(hash.as_str()) {
        return Ok(DocRead::Unchanged);
    }
    Ok(DocRead::Text { text, hash })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn hook(mode: &str, file: &str) -> serde_json::Value {
        json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "permission_mode": mode,
            "tool_input": { "file_path": file },
        })
    }

    #[test]
    fn a_plan_mode_write_under_the_plans_folder_is_a_plan_file() {
        let home = Path::new(if cfg!(windows) {
            r"C:\Users\me\.claude"
        } else {
            "/home/me/.claude"
        });
        let native = home.join("plans").join("gentle-fox.md");
        let forward = native.to_string_lossy().replace('\\', "/");
        for file in [native.to_string_lossy().into_owned(), forward] {
            assert_eq!(
                plan_file_from_hook(&hook("plan", &file), home),
                Some(native.clone()),
                "{file}"
            );
        }
        let lower_drive = native.to_string_lossy().replacen('C', "c", 1);
        assert_eq!(
            plan_file_from_hook(&hook("plan", &lower_drive), home),
            Some(native.clone())
        );

        let elsewhere = home.join("projects").join("x.md");
        let text = home.join("plans").join("notes.txt");
        let escape = home.join("plans").join("..").join("CLAUDE.md");
        for input in [
            hook("auto", &native.to_string_lossy()),
            hook("default", &native.to_string_lossy()),
            hook("plan", &elsewhere.to_string_lossy()),
            hook("plan", &text.to_string_lossy()),
            hook("plan", &escape.to_string_lossy()),
            hook("plan", "README.md"),
            json!({
                "hook_event_name": "PreToolUse",
                "tool_name": "Write",
                "permission_mode": "plan",
                "tool_input": { "file_path": native },
            }),
            json!({
                "tool_name": "Read",
                "permission_mode": "plan",
                "tool_input": { "file_path": native },
            }),
            json!({ "permission_mode": "plan", "tool_input": { "file_path": native } }),
            json!({ "tool_name": "Edit", "permission_mode": "plan" }),
            json!({ "tool_name": "Edit", "permission_mode": "plan", "tool_input": { "file_path": 3 } }),
            json!({ "tool_input": { "file_path": native } }),
            json!("plan"),
        ] {
            assert_eq!(plan_file_from_hook(&input, home), None, "{input}");
        }
    }

    #[test]
    fn a_plan_file_spelt_through_another_path_to_the_plans_folder_is_a_plan_file() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real-home");
        std::fs::create_dir_all(real.join("plans")).unwrap();
        std::fs::create_dir_all(real.join("projects")).unwrap();
        let link = dir.path().join("link-home");
        let home = if symlink_dir(&real, &link) {
            link
        } else {
            real.clone()
        };
        let plans = real.join("plans").canonicalize().unwrap();
        let written = plans.join("gentle-fox.md");
        std::fs::write(&written, "# Plan").unwrap();
        for file in [written, plans.join("not-yet.md")] {
            assert_eq!(
                plan_file_from_hook(&hook("plan", &file.to_string_lossy()), &home),
                Some(normalise(&file)),
                "{}",
                file.display()
            );
        }
        let elsewhere = real.join("projects").canonicalize().unwrap().join("x.md");
        assert_eq!(
            plan_file_from_hook(&hook("plan", &elsewhere.to_string_lossy()), &home),
            None
        );
    }

    struct Worker {
        _dir: tempfile::TempDir,
        root: PathBuf,
        worker: PathBuf,
        worktree: PathBuf,
        home: PathBuf,
    }

    fn worker() -> Worker {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let worker = root.join("work").join("acme-1");
        let worktree = worker.join("platform");
        let home = root.join("claude-home");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(home.join("plans")).unwrap();
        Worker {
            _dir: dir,
            root,
            worker,
            worktree,
            home,
        }
    }

    impl Worker {
        fn roots(&self) -> Roots {
            roots(
                &self.worker,
                std::slice::from_ref(&self.worktree),
                Some(&self.home),
            )
        }
    }

    fn summary(docs: &[Doc]) -> Vec<(String, DocKind)> {
        docs.iter().map(|d| (d.label.clone(), d.kind)).collect()
    }

    #[test]
    fn the_scan_finds_graft_docs_in_the_worker_and_its_worktrees() {
        let w = worker();
        let graft = w.worker.join(".claude").join("graft");
        write(&graft.join("plans").join("markdown-view.md"), "# Plan");
        write(&graft.join("plans").join("notes.txt"), "not markdown");
        write(
            &graft.join("research").join("doc-tabs").join("report.md"),
            "# Report",
        );
        write(
            &graft.join("research").join("doc-tabs").join("sources.md"),
            "s",
        );
        write(
            &graft.join("plans").join("a").join("b").join("deep.md"),
            "3",
        );
        write(
            &graft
                .join("plans")
                .join("a")
                .join("b")
                .join("c")
                .join("too-deep.md"),
            "4",
        );
        write(
            &w.worktree
                .join(".claude")
                .join("graft")
                .join("plans")
                .join("repo-plan.md"),
            "r",
        );
        write(
            &w.worker.join(".claude").join("plans").join("legacy.md"),
            "l",
        );
        write(&w.worker.join("README.md"), "not a doc");
        let gone = w.home.join("plans").join("gone.md");
        let kept = w.home.join("plans").join("kept.md");
        write(&kept, "k");

        let docs = list(&w.roots(), &[gone, kept.clone(), kept.clone()]);
        let mut found = summary(&docs);
        found.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            found,
            [
                ("deep".to_string(), DocKind::Plan),
                ("doc-tabs".to_string(), DocKind::Research),
                ("kept".to_string(), DocKind::PlanMode),
                ("legacy".to_string(), DocKind::Plan),
                ("markdown-view".to_string(), DocKind::Plan),
                ("repo-plan".to_string(), DocKind::Plan),
                ("sources".to_string(), DocKind::Research),
            ]
        );
        let paths: Vec<_> = docs.iter().map(|d| folded(&d.path)).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);

        std::fs::remove_file(graft.join("plans").join("markdown-view.md")).unwrap();
        std::fs::remove_file(&kept).unwrap();
        let labels: Vec<_> = list(&w.roots(), &[kept])
            .into_iter()
            .map(|d| d.label)
            .collect();
        assert!(!labels.contains(&"markdown-view".to_string()));
        assert!(!labels.contains(&"kept".to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn plan_files_differing_only_in_case_or_slashes_list_once() {
        let w = worker();
        let plan = w.home.join("plans").join("fox.md");
        write(&plan, "p");
        let other = PathBuf::from(plan.to_string_lossy().replace('\\', "/").to_uppercase());
        assert_eq!(list(&w.roots(), &[plan, other]).len(), 1);
    }

    fn symlink_dir(target: &Path, link: &Path) -> bool {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(target, link).or_else(|_| {
            std::process::Command::new("cmd")
                .arg("/c")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .map(|_| ())
        });
        made.is_ok() && link.is_dir()
    }

    fn symlink_file(target: &Path, link: &Path) -> bool {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(target, link);
        made.is_ok()
    }

    #[test]
    fn a_graft_symlink_out_of_its_worktree_is_not_a_root() {
        let w = worker();
        let outside = w.root.join("outside");
        write(&outside.join("plans").join("secret.md"), "s");
        if !symlink_dir(&outside, &w.worktree.join(".claude").join("graft")) {
            eprintln!("skipped: this OS user can't create symlinks");
            return;
        }
        let roots = w.roots();
        assert!(list(&roots, &[]).is_empty());
        let secret = w
            .worktree
            .join(".claude")
            .join("graft")
            .join("plans")
            .join("secret.md");
        assert!(read(&roots, &[], &secret, None).is_err());
    }

    #[test]
    fn a_graft_plans_symlink_to_its_own_repo_is_not_a_root() {
        let w = worker();
        write(&w.worktree.join("README.md"), "r");
        let plans = w.worktree.join(".claude").join("graft").join("plans");
        if !symlink_dir(&w.worktree, &plans) {
            eprintln!("skipped: this OS user can't create symlinks");
            return;
        }
        let roots = w.roots();
        assert!(list(&roots, &[]).is_empty());
        assert!(read(&roots, &[], &plans.join("README.md"), None).is_err());
    }

    #[test]
    fn a_worktree_symlinked_out_of_the_worker_is_not_scanned() {
        let w = worker();
        let outside = w.root.join("outside");
        write(
            &outside
                .join(".claude")
                .join("graft")
                .join("plans")
                .join("secret.md"),
            "s",
        );
        let linked = w.worker.join("linked");
        if !symlink_dir(&outside, &linked) {
            eprintln!("skipped: this OS user can't create symlinks");
            return;
        }
        let roots = roots(&w.worker, &[linked], Some(&w.home));
        assert!(list(&roots, &[]).is_empty());
    }

    #[test]
    fn reads_are_limited_to_the_roots_and_recorded_plan_files() {
        let w = worker();
        let plan = w
            .worker
            .join(".claude")
            .join("graft")
            .join("plans")
            .join("p.md");
        write(&plan, "first");
        let unrecorded = w.home.join("plans").join("other.md");
        write(&unrecorded, "o");
        let readme = w.worktree.join("README.md");
        write(&readme, "r");
        let text_file = plan.with_extension("txt");
        write(&text_file, "t");
        let roots = w.roots();

        assert!(read(&roots, &[], &unrecorded, None).is_err());
        assert!(read(&roots, &[], &readme, None).is_err());
        assert!(read(&roots, &[], &text_file, None).is_err());
        let escape = plan.parent().unwrap().join("..").join("plans").join("p.md");
        assert!(read(&roots, &[], &escape, None).is_err());
        assert!(read(&roots, std::slice::from_ref(&readme), &readme, None).is_err());
        assert!(matches!(
            read(&roots, std::slice::from_ref(&unrecorded), &unrecorded, None).unwrap(),
            DocRead::Text { .. }
        ));
    }

    #[test]
    fn a_read_reports_missing_unchanged_and_changed_text() {
        let w = worker();
        let plan = w
            .worker
            .join(".claude")
            .join("graft")
            .join("plans")
            .join("p.md");
        write(&plan, "first");
        let roots = w.roots();

        let DocRead::Text { text, hash } = read(&roots, &[], &plan, None).unwrap() else {
            panic!("expected text");
        };
        assert_eq!(text, "first");
        assert_eq!(
            read(&roots, &[], &plan, Some(&hash)).unwrap(),
            DocRead::Unchanged
        );

        write(&plan, "again");
        let DocRead::Text { text, hash: next } = read(&roots, &[], &plan, Some(&hash)).unwrap()
        else {
            panic!("a same-length rewrite is a change");
        };
        assert_eq!(text, "again");
        assert_ne!(next, hash);

        std::fs::remove_file(&plan).unwrap();
        assert_eq!(
            read(&roots, &[], &plan, Some(&next)).unwrap(),
            DocRead::Missing
        );
        let recorded = w.home.join("plans").join("gone.md");
        assert_eq!(
            read(&roots, std::slice::from_ref(&recorded), &recorded, None).unwrap(),
            DocRead::Missing
        );
    }

    #[test]
    fn a_doc_over_2_mb_is_refused() {
        let w = worker();
        let plans = w.worker.join(".claude").join("graft").join("plans");
        let big = plans.join("big.md");
        write(&big, &"x".repeat(MAX_DOC_BYTES as usize + 1));
        let limit = plans.join("limit.md");
        write(&limit, &"x".repeat(MAX_DOC_BYTES as usize));
        let roots = w.roots();
        assert!(read(&roots, &[], &big, None).is_err());
        assert!(matches!(
            read(&roots, &[], &limit, None).unwrap(),
            DocRead::Text { .. }
        ));
    }

    #[test]
    fn a_doc_symlink_out_of_the_roots_is_refused() {
        let w = worker();
        let outside = w.root.join("secret.md");
        write(&outside, "s");
        let link = w
            .worker
            .join(".claude")
            .join("graft")
            .join("plans")
            .join("link.md");
        if !symlink_file(&outside, &link) {
            eprintln!("skipped: this OS user can't create symlinks");
            return;
        }
        assert!(read(&w.roots(), &[], &link, None).is_err());
    }

    #[test]
    fn a_graft_doc_symlink_into_the_plans_folder_needs_a_recorded_plan() {
        let w = worker();
        let plan = w.home.join("plans").join("p.md");
        write(&plan, "p");
        let link = w
            .worker
            .join(".claude")
            .join("graft")
            .join("plans")
            .join("link.md");
        if !symlink_file(&plan, &link) {
            eprintln!("skipped: this OS user can't create symlinks");
            return;
        }
        assert!(read(&w.roots(), &[], &link, None).is_err());
    }

    #[test]
    fn a_markdown_symlink_to_a_text_file_in_the_same_root_is_refused() {
        let w = worker();
        let plans = w.worker.join(".claude").join("graft").join("plans");
        let text = plans.join("notes.txt");
        write(&text, "t");
        let link = plans.join("notes.md");
        if !symlink_file(&text, &link) {
            eprintln!("skipped: this OS user can't create symlinks");
            return;
        }
        assert!(read(&w.roots(), &[], &link, None).is_err());
    }

    #[test]
    fn a_read_works_through_a_non_canonical_temp_path() {
        let w = worker();
        let plan = w
            .worker
            .join(".claude")
            .join("graft")
            .join("research")
            .join("t")
            .join("report.md");
        write(&plan, "# Findings");
        assert!(matches!(
            read(&w.roots(), &[], &plan, None).unwrap(),
            DocRead::Text { text, .. } if text == "# Findings"
        ));
    }
}
