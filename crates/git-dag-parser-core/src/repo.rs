//! Finds the Git directory of a repository

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::error::ParseError;

/// Find the .git directory for a repository
pub fn find_git_dir(repo_path: &Path) -> Result<PathBuf> {
    let git_dir = repo_path.join(".git");

    if git_dir.is_dir() {
        return Ok(git_dir);
    }

    // Check if repo_path itself is a bare repository
    if repo_path.join("objects").is_dir() && repo_path.join("refs").is_dir() {
        return Ok(repo_path.to_path_buf());
    }

    // Check if .git is a file (worktree)
    if git_dir.is_file() {
        let content = std::fs::read_to_string(&git_dir).context("Failed to read .git file")?;

        if let Some(path) = content.strip_prefix("gitdir: ") {
            let path = path.trim();
            let resolved = if Path::new(path).is_absolute() {
                PathBuf::from(path)
            } else {
                repo_path.join(path)
            };

            if resolved.is_dir() {
                return Ok(resolved);
            }
        }
    }

    Err(ParseError::NotAGitRepo(repo_path.display().to_string()).into())
}

/// The directory with the objects, refs and config of the repository. For
/// the Git directory of a linked worktree, `commondir` gives its path;
/// otherwise it is `git_dir` itself.
pub(crate) fn common_dir(git_dir: &Path) -> Result<PathBuf> {
    let file = git_dir.join("commondir");
    if !file.is_file() {
        return Ok(git_dir.to_path_buf());
    }
    let path = std::fs::read_to_string(&file).context("Failed to read commondir")?;
    let common = git_dir.join(path.trim());
    // Without this check, the parse would find no objects and give no error
    if !common.join("objects").is_dir() {
        return Err(ParseError::NotAGitRepo(common.display().to_string()).into());
    }
    Ok(common)
}

/// Name and directory of each linked worktree. The name is as in Git's name
/// for the `HEAD` of another worktree, `worktrees/<name>/HEAD`.
pub(crate) fn linked_worktrees(common_dir: &Path) -> Result<Vec<(Vec<u8>, PathBuf)>> {
    let dir = common_dir.join("worktrees");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    std::fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            let name = [b"worktrees/", entry.file_name().as_encoded_bytes()].concat();
            Ok((name, entry.path()))
        })
        .collect()
}

/// Return an error if the repository uses SHA-256 object hashes. The parser
/// reads only SHA-1 hashes of `HASH_LEN` bytes, so it would read a SHA-256
/// store wrong.
pub fn check_object_format(git_dir: &Path) -> Result<()> {
    let config = match std::fs::read(git_dir.join("config")) {
        Ok(bytes) => bytes,
        // Git reads a repository with no config file as SHA-1
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("Failed to read the git config"),
    };
    if uses_sha256(&String::from_utf8_lossy(&config)) {
        return Err(ParseError::UnsupportedObjectFormat.into());
    }
    Ok(())
}

/// True if `config` sets `extensions.objectFormat` to `sha256`. Section and
/// key names in git config are not case-sensitive; the value is.
fn uses_sha256(config: &str) -> bool {
    let mut in_extensions = false;
    for line in config.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            // A section with a subsection, such as `[remote "x"]`, is not
            // `[extensions]`.
            in_extensions = header
                .split_once(']')
                .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("extensions"));
            continue;
        }
        if !in_extensions {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("objectformat") {
            let value = value.split(['#', ';']).next().unwrap_or_default();
            return value.trim().trim_matches('"') == "sha256";
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_object_format_sha256_is_sha256() {
        let config =
            "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectformat = sha256\n";
        assert!(uses_sha256(config));
    }

    #[test]
    fn section_and_key_names_are_not_case_sensitive() {
        let config = "[Extensions]\n\tobjectFormat = sha256\n";
        assert!(uses_sha256(config));
    }

    #[test]
    fn a_config_without_the_key_is_sha1() {
        let config = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n";
        assert!(!uses_sha256(config));
    }

    #[test]
    fn the_key_in_another_section_is_ignored() {
        let config =
            "[core]\n\tobjectformat = sha256\n[remote \"extensions\"]\n\tobjectformat = sha256\n";
        assert!(!uses_sha256(config));
    }

    #[test]
    fn comments_and_quotes_around_the_value_are_ignored() {
        assert!(uses_sha256(
            "[extensions]\n\tobjectformat = \"sha256\" # new format\n"
        ));
        assert!(!uses_sha256("[extensions]\n\t# objectformat = sha256\n"));
    }

    #[test]
    fn a_config_that_cannot_be_read_is_an_error_but_a_missing_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_object_format(dir.path()).is_ok());
        // A read of a directory fails, also for root
        std::fs::create_dir(dir.path().join("config")).unwrap();
        assert!(check_object_format(dir.path()).is_err());
    }

    #[test]
    fn common_dir_follows_commondir_to_a_directory_with_objects() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let worktree = main.join("worktrees/wt");
        std::fs::create_dir_all(&worktree).unwrap();
        assert_eq!(common_dir(&worktree).unwrap(), worktree);

        std::fs::write(worktree.join("commondir"), "../..\n").unwrap();
        assert!(common_dir(&worktree).is_err(), "no objects directory");
        std::fs::create_dir(main.join("objects")).unwrap();
        assert_eq!(common_dir(&worktree).unwrap(), worktree.join("../.."));

        std::fs::write(worktree.join("commondir"), main.to_str().unwrap()).unwrap();
        assert_eq!(common_dir(&worktree).unwrap(), main);
    }

    #[test]
    fn a_bare_repository_has_both_objects_and_refs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("objects")).unwrap();
        assert!(find_git_dir(dir.path()).is_err());
        std::fs::create_dir(dir.path().join("refs")).unwrap();
        assert_eq!(find_git_dir(dir.path()).unwrap(), dir.path());
    }
}
