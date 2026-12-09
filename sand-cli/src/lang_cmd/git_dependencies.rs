//! Explicit Git acquisition for the package loader's offline cache.

use anyhow::{Context, Result, ensure};
use sand_lang::{DiskFiles, LIBRARY_ROOT, Package, load_for_lock, package::GitLibrary};
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) fn fetch(root: &Path) -> Result<Package> {
    let mut count = 0;
    loop {
        let package = load_for_lock(root, &DiskFiles);
        let missing = package.missing_git_libraries();
        if missing.is_empty() {
            verify(&package)?;
            return Ok(package);
        }
        count += missing.len();
        ensure!(count <= 128, "a package supports at most 128 Git libraries");
        for (destination, library) in missing {
            fetch_one(destination, library)?;
        }
    }
}

pub(super) fn verify(package: &Package) -> Result<()> {
    for (directory, library) in package.cached_git_libraries() {
        let commit = git(directory, &["rev-parse", "--verify", "HEAD"])?;
        ensure!(
            std::str::from_utf8(&commit)?.trim() == library.rev,
            "cached library {} is not at its declared revision",
            directory.display()
        );
        let changes = git(
            directory,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        )?;
        ensure!(
            changes.is_empty(),
            "cached Git library {} has local changes",
            directory.display()
        );
    }
    Ok(())
}

fn fetch_one(destination: &Path, library: &GitLibrary) -> Result<()> {
    let cache = destination
        .parent()
        .context("Git library cache directory")?;
    fs::create_dir_all(cache)?;
    let staging = tempfile::tempdir_in(cache)?;
    let repository = staging.path();
    let object_format = if library.rev.len() == 64 {
        "sha256"
    } else {
        "sha1"
    };
    git(
        repository,
        &["init", "--template=", "--object-format", object_format],
    )?;
    git(
        repository,
        &[
            "fetch",
            "--no-tags",
            "--depth=1",
            "--",
            &library.git,
            &library.rev,
        ],
    )
    .context("fetching the pinned Git revision")?;
    let commit = git(
        repository,
        &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
    )?;
    ensure!(
        std::str::from_utf8(&commit)?.trim() == library.rev,
        "Git returned a different revision than the declared commit"
    );
    let files = git(repository, &["ls-tree", "-r", "-z", "FETCH_HEAD"])?;
    ensure!(
        files
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .all(|entry| {
                entry.starts_with(b"100644 blob ") || entry.starts_with(b"100755 blob ")
            }),
        "Git libraries must contain regular files and cannot contain symlinks or submodules"
    );
    git(repository, &["checkout", "--detach", "FETCH_HEAD"])?;
    ensure!(
        repository.join(LIBRARY_ROOT).is_file(),
        "Git library has no {LIBRARY_ROOT} at its root"
    );
    match fs::rename(repository, destination) {
        Ok(()) => Ok(()),
        Err(_) if destination.join(LIBRARY_ROOT).is_file() => Ok(()),
        Err(error) => Err(error).context("publishing the fetched library into its cache"),
    }
}

fn git(directory: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    if args[0] == "checkout" {
        // Authentication may use the user's Git configuration during fetch.
        // Materializing source must not run locally configured smudge filters.
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
    }
    let output = command
        .current_dir(directory)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .context("running Git for Sand library acquisition")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}
