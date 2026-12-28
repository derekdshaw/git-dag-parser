//! Reads the bodies of objects in the order of the caller. A parse does not
//! run this.
//!
//! A caller that needs file contents often needs them in history order: each
//! version of a file after the version that it replaces. The work units of
//! pass 2 do not have that order, because they follow the delta families of
//! each pack.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::Result;
use rayon::prelude::*;
use tracing::info;

use super::bodies::{hex, read_loose, read_packed};
use super::pack::PackReader;
use super::scan::{scan_repository, Scanned};
use super::ParseOptions;
use crate::error::ParseError;
use crate::models::container::ObjectHash;
use crate::repo;

/// Call `visit` for each object of each group, with the position of the
/// group in `groups`, the hash of the object, and its full body. The objects
/// can be of any kind.
///
/// - The objects of one group come in the order of the group, on one thread.
///   An object that is in the groups more than one time is visited each time.
/// - Groups run in parallel, on the current rayon pool. They start in the
///   order of `groups`, so put the largest first: a large group that starts
///   last keeps one thread busy after the others are done.
/// - Each thread has its own `S`, so `visit` needs no locks. The result has
///   the `S` of each thread of the pool, in no useful order, also of a thread
///   that visited nothing.
/// - The body is borrowed. It is not checked against the hash.
///
/// Each call reads all object headers again, and each group makes its own
/// readers. So use few calls, and do not make a group for each object.
///
/// # Errors
///
/// - The repository is one that `parse_objects_with` does not accept.
/// - A hash is not in the repository (`ParseError::ObjectNotFound`). Then
///   nothing is visited.
/// - A body cannot be read, or `visit` gives an error. Then no other group
///   starts, but the groups of other threads run to their end.
///
/// # Example
///
/// ```no_run
/// use std::path::Path;
///
/// use git_dag_parser_core::models::container::ObjectHash;
/// use git_dag_parser_core::parser::{visit_groups, ParseOptions};
///
/// # fn example(versions_of_a: Vec<ObjectHash>, versions_of_b: Vec<ObjectHash>) -> anyhow::Result<()> {
/// // Count the bytes of all versions of two files
/// let counts = visit_groups(
///     Path::new("repo/.git"),
///     &ParseOptions::default(),
///     &[versions_of_a, versions_of_b],
///     |bytes: &mut usize, _group, _hash, body| {
///         *bytes += body.len();
///         Ok(())
///     },
/// )?;
/// println!("{} bytes", counts.iter().sum::<usize>());
/// # Ok(())
/// # }
/// ```
pub fn visit_groups<S, V>(
    git_dir: &Path,
    options: &ParseOptions,
    groups: &[Vec<ObjectHash>],
    visit: V,
) -> Result<Vec<S>>
where
    S: Default + Send,
    V: Fn(&mut S, usize, &ObjectHash, &[u8]) -> Result<()> + Sync,
{
    let scanned = &scan_repository(&repo::checked_git_dir(git_dir)?)?;
    let start = Instant::now();

    // The primary copy of each object, as positions in `container.copies`.
    // All of them before the first visit, so that an unknown hash does not
    // stop the caller in the middle of its work.
    let scan = &scanned.scan;
    let groups: Vec<Vec<usize>> = groups
        .par_iter()
        .map(|group| {
            let primary = |hash| match scan.index.get(hash) {
                Some(id) => Ok(scan.primary(id)),
                None => Err(ParseError::ObjectNotFound(hex(hash)).into()),
            };
            group.iter().map(primary).collect()
        })
        .collect::<Result<_>>()?;

    let threads = rayon::current_num_threads();
    let cache_limit = share(options.delta_cache_limit, threads);
    // A shared counter and not `par_iter`, which splits the groups in halves
    // and so does not start them in order
    let next = AtomicUsize::new(0);
    let states = rayon::broadcast(|_| {
        let mut state = S::default();
        loop {
            let number = next.fetch_add(1, Ordering::Relaxed);
            let Some(group) = groups.get(number) else {
                return Ok(state);
            };
            let read = read_group(scanned, group, cache_limit, |hash, body| {
                visit(&mut state, number, hash, body)
            });
            if let Err(e) = read {
                next.store(groups.len(), Ordering::Relaxed);
                return Err(e);
            }
        }
    })
    .into_iter()
    .collect::<Result<_>>()?;

    info!(
        "Visited {} objects in {} groups on {} threads in {:?}",
        groups.iter().map(Vec::len).sum::<usize>(),
        groups.len(),
        threads,
        start.elapsed()
    );
    Ok(states)
}

/// The part of the byte limit `limit` for each of `parts` caches that are in
/// memory at the same time. A group of only loose objects has no caches.
fn share(limit: u64, parts: usize) -> u64 {
    limit / parts.max(1) as u64
}

/// Read the bodies of the copies at positions `group` of `container.copies`,
/// in that order. The delta caches of the readers hold at most `cache_limit`
/// bytes together.
fn read_group(
    scanned: &Scanned,
    group: &[usize],
    cache_limit: u64,
    mut visit: impl FnMut(&ObjectHash, &[u8]) -> Result<()>,
) -> Result<()> {
    let Scanned {
        scan,
        packs,
        objects_dir,
        ..
    } = scanned;
    let copies = &scan.container.copies;

    // A reader must know its reads before the first one, and it reads one
    // pack. So each pack of the group gets a reader for its part of the
    // group, and the loop below takes the next body from the correct one.
    let mut reads: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &copy in group {
        if let Some(pack) = copies[copy].pack() {
            let pos = copy - packs[pack].first_copy;
            reads.entry(pack).or_default().push(pos);
        }
    }
    let cache_limit = share(cache_limit, reads.len());
    let mut readers: BTreeMap<usize, PackReader> = reads
        .iter()
        .map(|(&pack, reads)| {
            let open = &packs[pack];
            let reader = PackReader::new(
                &open.data,
                &open.index,
                &open.graph,
                &copies[open.first_copy..open.first_copy + open.index.entries.len()],
                reads.iter().copied(),
                cache_limit,
            );
            (pack, reader)
        })
        .collect();

    for &copy in group {
        let hash = scan.container.hash_of(copies[copy].object());
        match copies[copy].pack() {
            Some(pack) => {
                let reader = readers.get_mut(&pack).expect("each pack has a reader");
                visit(&hash, read_packed(scan, &packs[pack], reader, copy)?)?;
            }
            None => visit(&hash, &read_loose(scan, objects_dir, copy)?)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::share;

    #[test]
    fn the_caches_together_stay_within_the_limit() {
        assert_eq!(share(100, 1), 100);
        assert_eq!(share(100, 8), 12);
        assert_eq!(share(3, 8), 0);
        assert_eq!(share(100, 0), 100);
    }
}
