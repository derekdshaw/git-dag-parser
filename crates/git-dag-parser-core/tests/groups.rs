//! `visit_groups` against `git cat-file`

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{bail, Result};
use git_dag_parser_core::error::ParseError;
use git_dag_parser_core::models::container::ObjectHash;
use git_dag_parser_core::parser::{parse_objects, visit_groups, ParseOptions};
use test_fixtures::{count_by_kind, hex, Repo};

/// One call of `visit`: the group, the hash, and the body
type Visit = (usize, ObjectHash, Vec<u8>);

/// Two packs with different objects, and loose objects
fn packs_and_loose() -> Repo {
    let repo = Repo::with_history();
    repo.git(&["repack", "-d", "-q"]);
    repo.write("loose.txt", "changed, and loose again\n");
    repo.write("src/lib.rs", "// loose\n");
    repo.commit("a second loose commit");
    assert_eq!(repo.pack_count(), 2);
    assert!(repo.loose_object_count() > 0 && repo.deltified_count() > 0);
    repo
}

/// The hash of each object, in hash order. That order mixes the kinds, the
/// packs, and the loose objects.
fn all_hashes(git_dir: &Path) -> Vec<ObjectHash> {
    let c = parse_objects(git_dir).unwrap().container;
    let mut hashes: Vec<ObjectHash> = c.commits.iter().map(|o| o.hash).collect();
    hashes.extend(c.trees.iter().map(|o| o.hash));
    hashes.extend(c.blobs.iter().map(|o| o.hash));
    hashes.extend(c.tags.iter().map(|o| o.hash));
    hashes.sort_unstable();
    hashes
}

/// The visits of each thread, in order
fn visits(
    git_dir: &Path,
    threads: usize,
    delta_cache_limit: u64,
    groups: &[Vec<ObjectHash>],
) -> Result<Vec<Vec<Visit>>> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap();
    pool.install(|| {
        visit_groups(
            git_dir,
            &ParseOptions { delta_cache_limit },
            groups,
            |seen: &mut Vec<Visit>, group, hash, body| {
                seen.push((group, *hash, body.to_vec()));
                Ok(())
            },
        )
    })
}

/// The error of a call that visits nothing
fn refused(git_dir: &Path, groups: &[Vec<ObjectHash>]) -> anyhow::Error {
    let calls = AtomicUsize::new(0);
    let err = visit_groups(
        git_dir,
        &ParseOptions::default(),
        groups,
        |_: &mut (), _, _, _| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        },
    )
    .expect_err("the call must fail");
    assert_eq!(calls.into_inner(), 0, "nothing is visited: {err:#}");
    err
}

#[test]
fn bodies_of_all_kinds_match_git() {
    for repo in [
        packs_and_loose(),
        Repo::with_overlapping_packs(),
        Repo::with_refs_and_merges(),
        Repo::with_non_utf8(),
    ] {
        let objects = repo.git_objects();
        let hashes = all_hashes(&repo.git_dir());
        assert_eq!(hashes.len(), objects.len());

        let seen = visits(&repo.git_dir(), 2, 1 << 30, &[hashes]).unwrap();
        let seen: Vec<Visit> = seen.into_iter().flatten().collect();
        assert_eq!(seen.len(), objects.len(), "each object one time");
        for (_, hash, body) in seen {
            let hash = hex(&hash);
            let kind = &objects[&hash].kind;
            let git = repo.git(&["cat-file", kind, &hash]);
            assert!(body == git, "{kind} {hash} has the wrong body");
        }
    }
    let kinds = count_by_kind(&packs_and_loose().git_objects());
    assert_eq!(kinds.len(), 4, "the fixture has each kind: {kinds:?}");
}

/// The order of the caller stays, across packs and loose objects, for each
/// size of the delta cache and each number of threads
#[test]
fn a_group_keeps_its_order_on_one_thread() {
    let repo = packs_and_loose();
    let git_dir = repo.git_dir();

    // The group must go back and forth between the packs and the loose files
    let c = parse_objects(&git_dir).unwrap().container;
    let place: HashMap<ObjectHash, Option<usize>> = c
        .copies
        .iter()
        .filter(|copy| copy.is_primary)
        .map(|copy| (c.hash_of(copy.object()), copy.pack()))
        .collect();
    let forward = all_hashes(&git_dir);
    let changes = forward
        .windows(2)
        .filter(|pair| place[&pair[0]] != place[&pair[1]])
        .count();
    assert!(changes > 5, "only {changes} changes of the place");

    let backward: Vec<ObjectHash> = forward.iter().rev().copied().collect();
    let groups = [forward, backward];
    for threads in [1, 2, 8] {
        for cache in [0, 1, 4096, 1 << 30] {
            let states = visits(&git_dir, threads, cache, &groups).unwrap();
            assert_eq!(states.len(), threads, "one state for each thread");
            for (number, group) in groups.iter().enumerate() {
                let of_group = |s: &Vec<Visit>| s.iter().any(|v| v.0 == number);
                let on: Vec<_> = states.iter().filter(|s| of_group(s)).collect();
                assert_eq!(on.len(), 1, "group {number} is on one thread");
                let order: Vec<ObjectHash> = on[0]
                    .iter()
                    .filter(|v| v.0 == number)
                    .map(|v| v.1)
                    .collect();
                assert_eq!(&order, group, "{threads} threads, cache {cache}");
            }
        }
    }
}

#[test]
fn groups_start_in_the_order_of_the_caller() {
    let repo = packs_and_loose();
    let groups: Vec<Vec<ObjectHash>> = all_hashes(&repo.git_dir())
        .into_iter()
        .map(|hash| vec![hash])
        .collect();
    let states = visits(&repo.git_dir(), 1, 1 << 30, &groups).unwrap();
    let order: Vec<usize> = states[0].iter().map(|v| v.0).collect();
    assert_eq!(order, (0..groups.len()).collect::<Vec<_>>());
}

#[test]
fn an_object_is_visited_each_time_it_is_in_the_groups() {
    let repo = packs_and_loose();
    let hashes = all_hashes(&repo.git_dir());
    let twice = [&hashes[..], &hashes[..]].concat();
    let groups = [twice.clone(), hashes.clone()];
    for cache in [0, 1 << 30] {
        let states = visits(&repo.git_dir(), 1, cache, &groups).unwrap();
        let mut bodies: HashMap<ObjectHash, Vec<&[u8]>> = HashMap::new();
        for (_, hash, body) in &states[0] {
            bodies.entry(*hash).or_default().push(body);
        }
        assert_eq!(bodies.len(), hashes.len());
        for (hash, bodies) in bodies {
            assert_eq!(bodies.len(), 3, "{}", hex(&hash));
            assert!(bodies.iter().all(|b| *b == bodies[0]), "{}", hex(&hash));
        }
    }
}

#[test]
fn no_groups_and_empty_groups_visit_nothing() {
    let repo = Repo::with_history();
    let hash = all_hashes(&repo.git_dir())[0];
    let states = visits(&repo.git_dir(), 2, 1 << 30, &[]).unwrap();
    assert_eq!(states, [vec![], vec![]]);

    // An empty group keeps its number
    let states = visits(&repo.git_dir(), 1, 1 << 30, &[vec![], vec![hash], vec![]]).unwrap();
    assert_eq!(states[0].len(), 1);
    assert_eq!((states[0][0].0, states[0][0].1), (1, hash));
}

#[test]
fn an_unknown_hash_gives_an_error_before_the_first_visit() {
    let repo = Repo::with_history();
    let known = all_hashes(&repo.git_dir());
    let unknown = [0xab; 20];
    let err = refused(&repo.git_dir(), &[known, vec![unknown]]);
    match err.downcast_ref() {
        Some(ParseError::ObjectNotFound(hash)) => assert_eq!(*hash, hex(&unknown)),
        _ => panic!("wrong error: {err:#}"),
    }
}

/// The error of `visit` comes back as it is, and no other group starts
#[test]
fn an_error_of_visit_stops_the_work() {
    #[derive(Debug, thiserror::Error)]
    #[error("stop")]
    struct Stop;

    let repo = Repo::with_history();
    let groups: Vec<Vec<ObjectHash>> = all_hashes(&repo.git_dir())
        .chunks(2)
        .map(<[ObjectHash]>::to_vec)
        .collect();
    let calls = AtomicUsize::new(0);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let git_dir = repo.git_dir();
    let result = pool.install(|| {
        visit_groups(
            &git_dir,
            &ParseOptions::default(),
            &groups,
            |_: &mut (), group, _, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                if group == 1 {
                    return Err(Stop.into());
                }
                Ok(())
            },
        )
    });
    assert!(result.expect_err("visit fails").is::<Stop>());
    assert_eq!(calls.into_inner(), 3, "group 0, and one object of group 1");
}

/// With more threads, the others stop too, and the call still ends
#[test]
fn an_error_on_one_of_many_threads_fails_the_call() {
    let repo = Repo::with_history();
    let hashes = all_hashes(&repo.git_dir());
    let bad = hashes[hashes.len() / 2];
    let groups: Vec<Vec<ObjectHash>> = hashes.into_iter().map(|h| vec![h]).collect();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(8)
        .build()
        .unwrap();
    let git_dir = repo.git_dir();
    let result = pool.install(|| {
        visit_groups(
            &git_dir,
            &ParseOptions::default(),
            &groups,
            |_: &mut (), _, hash, _| {
                if *hash == bad {
                    bail!("bad object");
                }
                Ok(())
            },
        )
    });
    let err = result.expect_err("one visit fails");
    assert_eq!(err.to_string(), "bad object");
}

/// Damage in a blob: a parse does not read it, `visit_groups` finds it
#[test]
fn a_damaged_body_gives_an_error_with_the_object_and_the_pack() {
    let repo = Repo::new();
    // Not compressible, so the damage is in the data of the zlib stream
    let noise: Vec<u8> = (0..4096u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    repo.write("noise.bin", &noise);
    repo.commit("noise");
    repo.git(&["repack", "-a", "-d", "-q"]);
    let blob = String::from_utf8(repo.git(&["rev-parse", "HEAD:noise.bin"])).unwrap();
    let blob = blob.trim();

    let entries = repo.verify_pack_entries();
    let ((_, offset), (_, size)) = entries.iter().find(|(_, (h, _))| h == blob).unwrap();
    let pack = &repo.pack_files("pack")[0];
    let mut data = fs::read(pack).unwrap();
    data[(offset + size / 2) as usize] ^= 0xff;
    // Git makes its packs read-only
    fs::remove_file(pack).unwrap();
    fs::write(pack, data).unwrap();

    let hashes = all_hashes(&repo.git_dir());
    let err = visits(&repo.git_dir(), 1, 1 << 30, &[hashes]).expect_err("the blob is damaged");
    let message = format!("{err:#}");
    let name = pack.file_name().unwrap().to_str().unwrap();
    assert!(message.contains(blob), "no hash: {message}");
    assert!(message.contains(name), "no pack: {message}");
}

#[test]
fn a_linked_worktree_reads_the_objects_of_the_repository() {
    let repo = packs_and_loose();
    let path = repo.work.parent().unwrap().join("wt");
    repo.git(&["worktree", "add", "-q", "--detach", path.to_str().unwrap()]);
    let worktree = repo.git_dir().join("worktrees/wt");
    let groups = [all_hashes(&repo.git_dir())];
    assert_eq!(
        visits(&worktree, 1, 1 << 30, &groups).unwrap(),
        visits(&repo.git_dir(), 1, 1 << 30, &groups).unwrap()
    );
}

#[test]
fn repositories_that_a_parse_does_not_accept_give_an_error() {
    let sha256 = Repo::with_sha256();
    let err = refused(&sha256.git_dir(), &[]);
    assert!(
        matches!(
            err.downcast_ref(),
            Some(ParseError::UnsupportedObjectFormat)
        ),
        "wrong error: {err:#}"
    );

    let repo = Repo::with_history();
    let shared = repo.work.parent().unwrap().join("shared");
    repo.git(&["clone", "-q", "--shared", ".", shared.to_str().unwrap()]);
    let err = refused(&shared.join(".git"), &[]);
    assert!(
        matches!(
            err.downcast_ref(),
            Some(ParseError::UnsupportedAlternates(_))
        ),
        "wrong error: {err:#}"
    );
}
