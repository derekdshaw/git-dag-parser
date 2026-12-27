//! The `init` command, run as a process on a fixture repository

use std::process::Command;

use test_fixtures::{count_by_kind, Repo};

/// The stdout of `init` on `repo` with the extra arguments
fn init(repo: &Repo, extra: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_git-dag-parser"))
        .arg("init")
        .arg("--repo")
        .arg(&repo.work)
        .args(extra)
        .env("RUST_LOG", "off")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "init {extra:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn has_line(out: &str, f: impl Fn(&str) -> bool) -> bool {
    out.lines().any(f)
}

#[test]
fn init_counts_the_trees_and_blobs_that_a_commit_introduced() {
    // Commits have all objects but one blob
    let repo = Repo::with_cruft_pack();
    let counts = count_by_kind(&repo.git_objects());
    let (trees, blobs) = (counts["tree"], counts["blob"]);
    let want = format!(
        "Introduced by a commit: {trees} of {trees} trees, {} of {blobs} blobs",
        blobs - 1
    );
    let out = init(&repo, &[]);
    assert!(has_line(&out, |l| l == want), "{want}\n{out}");
}

#[test]
fn init_prints_the_analysis_only_with_report() {
    let repo = Repo::with_history();

    let plain = init(&repo, &[]);
    assert!(has_line(&plain, |l| l == "=== DAG Summary ==="), "{plain}");
    assert!(!has_line(&plain, |l| l == "=== Analysis ==="), "{plain}");
    assert!(!has_line(&plain, |l| l.starts_with("Analysis:")), "{plain}");

    let report = init(&repo, &["--report"]);
    assert!(has_line(&report, |l| l == "=== Analysis ==="), "{report}");
    assert!(
        has_line(&report, |l| l.starts_with("Analysis:")),
        "{report}"
    );
    assert!(
        has_line(&report, |l| l.starts_with("Largest blobs")),
        "{report}"
    );
}

/// `init` with `--report` finds `total` objects, and divides by no zero total
fn assert_total(repo: &Repo, total: usize) {
    let out = init(repo, &["--report"]);
    let want = format!("Total:   {total}");
    assert!(has_line(&out, |l| l == want), "{want}\n{out}");
    assert!(!out.contains("NaN") && !out.contains("inf"), "{out}");
}

#[test]
fn init_accepts_a_repository_with_no_objects() {
    assert_total(&Repo::new(), 0);
}

#[test]
fn init_accepts_a_repository_with_one_blob_and_no_commit() {
    let repo = Repo::new();
    repo.git_with_input(&["hash-object", "-w", "--stdin"], b"a blob\n");
    assert_total(&repo, 1);
}
