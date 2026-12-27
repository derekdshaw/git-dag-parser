//! Linked worktrees: the parse reads the whole repository, from any of its
//! worktrees.

use std::fs;
use std::path::{Path, PathBuf};

use git_dag_parser_core::models::RefKind;
use git_dag_parser_core::parser::{parse_objects, ParseResult};
use git_dag_parser_core::repo::find_git_dir;
use test_fixtures::{hex, parsed_objects, Repo};

fn add_worktree(repo: &Repo, name: &str, args: &[&str]) -> PathBuf {
    let path = repo.work.parent().unwrap().join(name);
    let add = ["worktree", "add", "-q", path.to_str().unwrap()];
    repo.git(&[&add[..], args].concat());
    path
}

fn git_in(repo: &Repo, worktree: &Path, args: &[&str]) -> String {
    let out = repo.git(&[&["-C", worktree.to_str().unwrap()][..], args].concat());
    String::from_utf8(out).unwrap().trim().to_string()
}

fn parse(worktree: &Path) -> ParseResult {
    parse_objects(&find_git_dir(worktree).unwrap()).unwrap()
}

/// Name, kind and target of each ref
fn refs(parsed: &ParseResult) -> Vec<(String, RefKind, String)> {
    let c = &parsed.container;
    c.refs
        .iter()
        .map(|r| {
            let name = String::from_utf8(r.name.clone()).unwrap();
            (name, r.kind, hex(&c.hash_of(r.target.unwrap())))
        })
        .collect()
}

/// The new hash of each entry of one reflog, newest first as git shows them
fn reflog(parsed: &ParseResult, name: &str) -> Vec<String> {
    let entries = parsed.container.reflog_entries.iter().rev();
    entries
        .filter(|e| e.ref_name == name.as_bytes())
        .map(|e| hex(&e.new_hash))
        .collect()
}

#[test]
fn a_parse_from_any_worktree_reads_the_roots_of_all_of_them() {
    let repo = Repo::with_history();
    add_worktree(&repo, "on-branch", &["-b", "side"]);
    let wt = add_worktree(&repo, "wt", &["--detach"]);
    // A commit that only the reflog of the worktree keeps, one that only its
    // HEAD keeps, and a blob that only its index keeps
    fs::write(wt.join("reset.txt"), "reset\n").unwrap();
    git_in(&repo, &wt, &["add", "."]);
    git_in(&repo, &wt, &["commit", "-q", "-m", "to reset"]);
    git_in(&repo, &wt, &["reset", "-q", "--hard", "HEAD~1"]);
    fs::write(wt.join("kept.txt"), "kept\n").unwrap();
    git_in(&repo, &wt, &["add", "."]);
    git_in(&repo, &wt, &["commit", "-q", "-m", "kept"]);
    fs::write(wt.join("staged.txt"), "staged\n").unwrap();
    git_in(&repo, &wt, &["add", "."]);
    // A detached HEAD in the main worktree too
    repo.git(&["checkout", "-q", "--detach", "HEAD~1"]);

    let staged = git_in(&repo, &wt, &["rev-parse", ":staged.txt"]);
    let wt_log = git_in(&repo, &wt, &["reflog", "show", "--format=%H", "HEAD"]);
    let wt_log: Vec<&str> = wt_log.lines().collect();
    assert_eq!(wt_log.len(), 4, "{wt_log:?}");
    let main_log = String::from_utf8(repo.git(&["reflog", "show", "--format=%H", "HEAD"])).unwrap();
    let main_log: Vec<&str> = main_log.lines().collect();
    let mut expected_refs: Vec<(String, RefKind, String)> = repo
        .git_refs()
        .into_iter()
        .map(|(name, target)| (name.clone(), RefKind::from_name(name.as_bytes()), target))
        .collect();
    for (name, worktree) in [("HEAD", &repo.work), ("worktrees/wt/HEAD", &wt)] {
        let target = git_in(&repo, worktree, &["rev-parse", "HEAD"]);
        expected_refs.push((name.to_string(), RefKind::Head, target));
    }
    expected_refs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut index_roots = Vec::new();
    for worktree in [&repo.work, &wt] {
        let parsed = parse(worktree);
        let from = worktree.display();
        let c = &parsed.container;
        assert_eq!(parsed_objects(c), repo.git_objects(), "{from}");
        assert_eq!(refs(&parsed), expected_refs, "{from}");
        assert_eq!(reflog(&parsed, "worktrees/wt/HEAD"), wt_log, "{from}");
        assert_eq!(reflog(&parsed, "HEAD"), main_log, "{from}");
        let roots: Vec<String> = c.index_roots.iter().map(|&i| hex(&c.hash_of(i))).collect();
        assert!(roots.contains(&staged), "{from}");
        index_roots.push(roots);
    }
    assert_eq!(index_roots[0], index_roots[1]);
}

#[test]
fn a_worktree_of_a_sha256_repository_gives_an_error() {
    let repo = Repo::with_sha256();
    let wt = add_worktree(&repo, "wt", &["--detach"]);
    let err = parse_objects(&find_git_dir(&wt).unwrap())
        .err()
        .expect("the parse must fail");
    assert!(err.to_string().contains("SHA-256"), "{err:#}");
}
