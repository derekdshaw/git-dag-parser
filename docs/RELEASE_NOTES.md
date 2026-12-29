# Release notes

The newest changes are first. `#n` is a pull request. A hash is a commit from before the first pull request.

## Unreleased

### Features

- The library has a new function, `visit_groups`. It reads the full bodies of objects of any kind, also of blobs, in the order of the caller. An importer can thus read each version of a file after the version that it replaces. The program does not use it (#30).

### Bugs fixed

- `init` on a repository that uses the objects of another repository, for example after `git clone --shared` or `git clone --reference`, gave an incomplete result with no error. It now stops with an error (#29).

## 0.2.0 (2026-12-27)

This release corrects wrong results for linked work trees and for truncated packs.

### Features

None. The changes for users in this release are all bug fixes.

### Bugs fixed

**Linked work trees** (#27)

- `init` on a linked work tree found 0 objects and showed no error. It now parses the full repository, and the result is the same from each work tree.
- `init` on a repository with linked work trees showed objects as `Unreachable` that only a linked work tree keeps, although `git gc` keeps them. It now reads the `HEAD`, the `HEAD` reflog, and the index file of each linked work tree.
- `init` on a linked work tree of a SHA-256 repository did not show the "not supported" error. It now does.

**Truncated and damaged packs** (#26)

- If the last bytes of a pack were missing, `init` could show a normal result with no error. It now compares the checksum at the end of the pack with the pack index, and stops with an error if they are different.
- A pack with more bytes missing could cause a panic. It now gives an error.
- A truncated pack index (`.idx`) could cause a panic. It now gives an error.
- A delta that ends inside a copy instruction, a delta with a base before the start of the pack, and an object size that is too large for the memory now give an error.

### Tests and documents

- New tests for 92 gaps that `cargo mutants` found. `cargo mutants` does not include the benchmark code (#26).
- New tests for linked work trees and for repositories with no commits. The `git_oracle` test accepts a repository that stores the empty tree (#27).
- The README shows the remaining work, the limits, and how to use `cargo mutants` (#27).
- Some sentences in the documents have new words. Their meaning is the same (#25).

## 0.1.0 (2026-11-26)

The first release. It has archives for Linux (x86_64 and ARM64), macOS (x86_64 and ARM64), and Windows (x86_64).

The `analyze` and `query` commands are in the program, but they show only a message.

### Features

**Read a repository**

- `init` reads the packs, the loose objects, the refs, the reflogs, and the index file directly. It does not start `git` processes (3a0733d, 8cdd22c, #21).
- For each object: the hash, the size, the size on disk, and all copies on disk, also when more than one pack contains the object (62d6733, 506d3dd).
- For each commit: the root tree, the parents, and the time. A commit with a parent that is not in the repository has a mark, for example in a shallow clone (8cdd22c).
- The index file in versions 2, 3, and 4, also a split index (#21).

**Find the cause of repository bloat**

- The commit that introduced each tree and each blob (#20).
- The path where that commit added the tree or blob (#21).
- What keeps each object: a ref, only the index file, only a reflog, or nothing (#21).

**The analysis, `init --report`** (#22, #23)

- The largest blobs, the largest blobs that no ref keeps, and the largest trees.
- The commits that add the most blob data, and the paths with the most blob versions.
- The directories with the most data on disk, with and without their subdirectories.
- The count and size of each object type, and the number of refs of each kind.
- The copies on disk that are not necessary, and the largest objects that are stored without a delta.

**Speed and memory**

- The parse uses more than one thread. `RAYON_NUM_THREADS` sets the number (#10, #11, #12).
- `--delta-cache-size` sets the memory limit of the delta caches. The default is `1gb` (#7).
- Smaller data in memory, and fewer allocations (#2, #7, #9). Before this work, a parse of the linux repository stopped above 48 GB of memory. On 2026-11-09, it took 12 to 14 s and 9 GB on 32 threads.

**Output**

- A summary with the object counts, the delta cache counts, and the time of each step (#14).
- Log messages and a progress bar. `RUST_LOG` sets the log level (2a1689f).

**For developers**

- The parser is a separate library crate, `git-dag-parser-core` (#17).
- Tests that compare the parser with `git`, also on large repositories (151e24b, f117492), and benchmarks (eb425b2).
- CI on Linux, macOS, and Windows (#6). A new version in `Cargo.toml` makes a release automatically (#24).
- The MIT license (003ba6e).

### Bugs fixed

These bugs were in development versions before 0.1.0. No release had them.

- The size on disk of objects in packs was not correct (62d6733).
- An object in more than one pack was counted more than one time (62d6733).
- File names and commit messages that are not UTF-8 caused errors (62d6733).
- An object that the parser could not read was left out with only a warning. The parse now stops with an error (62d6733).
- Damage in the header of a loose object did not always give an error (506d3dd).
- A repository with no commits caused a panic (#2).
- A SHA-256 repository gave a result that was not correct. `init` now stops with an error (#19).
