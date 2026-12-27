//! The report passes of `init --report`, compared with git

use std::collections::{HashMap, HashSet};
use std::fs;

use git_dag_parser::attribution::Attribution;
use git_dag_parser::paths::Paths;
use git_dag_parser::reachability::Reachability;
use git_dag_parser::report;
use git_dag_parser_core::parser::{parse_objects, ParseResult};
use git_dag_parser_core::size::format_size;
use test_fixtures::{hex, Repo};

/// Size and paths of each blob in any commit, from `git ls-tree -r -l`
fn git_blobs(repo: &Repo) -> HashMap<String, (u64, HashSet<Vec<u8>>)> {
    let commits = String::from_utf8(repo.git(&["rev-list", "--all"])).unwrap();
    let mut blobs: HashMap<String, (u64, HashSet<Vec<u8>>)> = HashMap::new();
    for commit in commits.lines() {
        let out = repo.git(&["ls-tree", "-r", "-l", "-z", "--full-tree", commit]);
        for record in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
            // <mode> SP blob SP <hash> SP+ <size> TAB <path>
            let tab = record.iter().position(|&b| b == b'\t').unwrap();
            let fields = String::from_utf8(record[..tab].to_vec()).unwrap();
            let fields: Vec<&str> = fields.split_whitespace().collect();
            if fields[1] == "blob" {
                let blob = blobs.entry(fields[2].to_string()).or_default();
                blob.0 = fields[3].parse().unwrap();
                blob.1.insert(record[tab + 1..].to_vec());
            }
        }
    }
    blobs
}

#[test]
fn a_subtree_total_is_the_sum_of_the_blobs_below_the_directory() {
    let repo = Repo::with_history();
    let blobs = git_blobs(&repo);
    // Then the path of each blob does not depend on its owner commit
    assert!(blobs.values().all(|(_, paths)| paths.len() == 1));

    let parsed = parse_objects(&repo.git_dir()).unwrap();
    let attribution = Attribution::calculate(&parsed).unwrap();
    let paths = Paths::calculate(&parsed, &attribution);
    let dirs = report::directories(&parsed, &paths);

    let mut compared = 0;
    for (p, got) in dirs.subtree.iter().enumerate() {
        let dir = paths.bytes(p as u32, &parsed.names);
        let mut prefix = dir.clone();
        if !prefix.is_empty() {
            prefix.push(b'/');
        }
        let below = blobs
            .values()
            .filter(|(_, paths)| paths.iter().all(|path| path.starts_with(&prefix)));
        let (count, bytes) = below.fold((0, 0), |(n, b), (size, _)| (n + 1, b + size));
        assert_eq!(
            (got.blobs, got.blob_bytes),
            (count, bytes),
            "{}",
            String::from_utf8_lossy(&dir)
        );
        compared += usize::from(count > 0);
    }
    // The root, src and src/nested
    assert_eq!(compared, 3);
    assert!(dirs.subtree[0].trees >= dirs.direct[0].trees);
}

/// Paths of each tree in any commit. The path of a root tree is empty.
fn git_trees(repo: &Repo) -> HashMap<String, HashSet<String>> {
    let git = |args: &[&str]| String::from_utf8(repo.git(args)).unwrap();
    let mut trees: HashMap<String, HashSet<String>> = HashMap::new();
    for root in git(&["log", "--all", "--format=%T"]).lines() {
        trees.entry(root.into()).or_default().insert(String::new());
        for line in git(&["ls-tree", "-r", "-t", root]).lines() {
            // <mode> SP <type> SP <hash> TAB <path>
            let (object, path) = line.split_once('\t').unwrap();
            if let Some((_, hash)) = object.split_once(" tree ") {
                trees.entry(hash.into()).or_default().insert(path.into());
            }
        }
    }
    trees
}

#[test]
fn the_trees_of_a_directory_are_those_that_git_has_at_its_path() {
    let repo = Repo::with_history();
    let objects = repo.git_objects();
    // Trees, their entries and their size on disk, by path
    let mut want: HashMap<String, (u64, u64, u64)> = HashMap::new();
    for (hash, paths) in git_trees(&repo) {
        // Then the path does not depend on the owner commit of the tree
        assert_eq!(paths.len(), 1);
        let entries = repo.git(&["ls-tree", &hash]);
        let dir = want.entry(paths.into_iter().next().unwrap()).or_default();
        dir.0 += 1;
        dir.1 += entries.iter().filter(|&&b| b == b'\n').count() as u64;
        dir.2 += objects[&hash].size_disk;
    }

    let parsed = parse_objects(&repo.git_dir()).unwrap();
    let attribution = Attribution::calculate(&parsed).unwrap();
    let paths = Paths::calculate(&parsed, &attribution);
    let dirs = report::directories(&parsed, &paths);

    let got: HashMap<String, (u64, u64, u64)> = (0u32..)
        .zip(&dirs.direct)
        .filter(|(_, dir)| dir.trees > 0)
        .map(|(p, dir)| {
            let path = String::from_utf8(paths.bytes(p, &parsed.names)).unwrap();
            (path, (dir.trees, dir.entries, dir.tree_disk))
        })
        .collect();
    assert_eq!(got, want);
    assert!(want.len() == 3 && want.values().all(|dir| dir.0 > 1));
}

/// The lines of the report, and what they were made from
fn analyze(repo: &Repo) -> (Vec<String>, ParseResult) {
    let parsed = parse_objects(&repo.git_dir()).unwrap();
    let attribution = Attribution::calculate(&parsed).unwrap();
    let paths = Paths::calculate(&parsed, &attribution);
    let reachability = Reachability::calculate(&parsed, &attribution);
    let lines = report::analyze(&parsed, &attribution, &paths, &reachability);
    (lines, parsed)
}

/// The words of each line below the heading that starts with `heading`
fn section<'a>(lines: &'a [String], heading: &str) -> Vec<Vec<&'a str>> {
    let start = lines.iter().position(|l| l.starts_with(heading)).unwrap();
    lines[start + 1..]
        .iter()
        .take_while(|l| l.starts_with(' '))
        .map(|l| l.split_whitespace().collect())
        .collect()
}

#[test]
fn the_report_gives_the_count_sizes_and_share_of_each_type() {
    let repo = Repo::with_history();
    let objects = repo.git_objects();
    let all_disk: u64 = objects.values().map(|o| o.size_disk).sum();
    let want: Vec<String> = ["commit", "tree", "blob", "tag"]
        .iter()
        .map(|kind| {
            let of_kind = || objects.values().filter(|o| o.kind == *kind);
            let disk: u64 = of_kind().map(|o| o.size_disk).sum();
            format!(
                "{} {kind}s {} {} on disk ({:.1}%)",
                of_kind().count(),
                format_size(of_kind().map(|o| o.size).sum()),
                format_size(disk),
                100.0 * disk as f64 / all_disk as f64
            )
        })
        .collect();

    let (lines, _) = analyze(&repo);
    let got: Vec<String> = section(&lines, "Objects of each type")
        .iter()
        // The share is padded inside its parentheses
        .map(|words| words.join(" ").replace("( ", "("))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn the_report_counts_the_refs_of_each_kind() {
    let repo = Repo::with_refs_and_merges();
    // A `HEAD` that names a branch is not a ref of its own
    repo.git(&["checkout", "-q", "--detach"]);
    let refs = repo.git_refs();
    let count = |prefix: &str| {
        let names = refs.keys().filter(|name| name.starts_with(prefix));
        names.count().to_string()
    };
    let (lines, _) = analyze(&repo);
    assert_eq!(
        section(&lines, "Refs of each kind"),
        [
            [count("refs/heads/").as_str(), "Branch"],
            [count("refs/remotes/").as_str(), "Remote"],
            [count("refs/tags/").as_str(), "Tag"],
            ["1", "Stash"],
            ["1", "Head"],
            ["0", "Other"],
        ]
    );
}

#[test]
fn the_blobs_that_no_ref_keeps_are_not_in_state_ref() {
    let (repo, _) = Repo::with_reachability();
    let (lines, _) = analyze(&repo);
    // <size> <unit> <disk> <unit> on disk <state> ...
    let blobs = section(&lines, "Largest blobs that no ref keeps");
    assert_eq!(blobs.len(), 3);
    assert!(blobs.iter().all(|words| words[6] != "Ref"), "{blobs:?}");
}

#[test]
fn the_objects_stored_without_a_delta_are_whole_and_listed_one_time() {
    // Most objects have a copy in each of two packs
    let repo = Repo::with_overlapping_packs();
    let (lines, parsed) = analyze(&repo);
    let c = &parsed.container;
    // <disk> <unit> <size> <unit> <type> <hash> <path>
    let objects = section(&lines, "Largest objects stored without a delta");
    let hashes: HashSet<&str> = objects.iter().map(|words| words[5]).collect();
    assert_eq!(hashes.len(), 5);
    for hash in hashes {
        let mut copies = c.copies.iter().filter(|copy| copy.is_primary);
        let copy = copies.find(|copy| hex(&c.hash_of(copy.object())).starts_with(hash));
        assert!(!copy.unwrap().is_delta, "{hash}");
    }
}

#[test]
fn the_overhead_is_the_disk_size_of_the_copies_that_are_not_primary() {
    let repo = Repo::with_overlapping_packs();
    let objects = repo.git_dir().join("objects");

    // Every copy on disk: (hash, size on disk, is loose)
    let mut copies: Vec<(String, u64, bool)> = repo
        .verify_pack_entries()
        .into_values()
        .map(|(hash, size)| (hash, size, false))
        .collect();
    for dir in fs::read_dir(&objects).unwrap() {
        let dir = dir.unwrap().path();
        let prefix = dir.file_name().unwrap().to_string_lossy().into_owned();
        if dir.is_dir() && prefix.len() == 2 {
            for file in fs::read_dir(&dir).unwrap() {
                let file = file.unwrap();
                let hash = format!("{prefix}{}", file.file_name().to_string_lossy());
                copies.push((hash, file.metadata().unwrap().len(), true));
            }
        }
    }
    let packed: HashSet<&str> = copies
        .iter()
        .filter(|c| !c.2)
        .map(|c| c.0.as_str())
        .collect();
    let loose_packed: Vec<_> = copies
        .iter()
        .filter(|c| c.2 && packed.contains(c.0.as_str()))
        .collect();
    assert!(
        !loose_packed.is_empty(),
        "the fixture has a loose copy of a packed object"
    );

    let parsed = parse_objects(&repo.git_dir()).unwrap();
    let c = &parsed.container;
    let distinct = c.commits.len() + c.trees.len() + c.blobs.len() + c.tags.len();
    let primary_disk: u64 = c.commits.iter().map(|o| o.size_disk).sum::<u64>()
        + c.trees.iter().map(|o| o.size_disk).sum::<u64>()
        + c.blobs.iter().map(|o| o.size_disk).sum::<u64>()
        + c.tags.iter().map(|o| o.size_disk).sum::<u64>();

    assert_eq!(
        report::overhead(c),
        report::Overhead {
            extra_copies: (copies.len() - distinct) as u64,
            extra_disk: copies.iter().map(|c| c.1).sum::<u64>() - primary_disk,
            loose_packed: loose_packed.len() as u64,
            loose_packed_disk: loose_packed.iter().map(|c| c.1).sum(),
        }
    );
}
