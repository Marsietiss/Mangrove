//! The commit and branch a build was made from, for its log
//! (`VICTORY_BUILD_COMMIT`, `VICTORY_BUILD_BRANCH`). Empty when git or the
//! repository is missing. After flamingo 7b960f6a6.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn main() {
    // shortcut: says nothing of uncommitted changes, since the script reruns
    // only when HEAD or a branch moves.
    let commit = git(&["rev-parse", "--short=9", "HEAD"]).unwrap_or_default();
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    println!("cargo:rustc-env=VICTORY_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=VICTORY_BUILD_BRANCH={branch}");
    // A worktree keeps HEAD in its own git directory and the branches in the
    // shared one.
    let dirs = git(&["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).unwrap_or_default();
    for dir in dirs.lines() {
        for name in ["HEAD", "refs/heads", "packed-refs"] {
            let path = std::path::Path::new(dir).join(name);
            // A path that is not there would rerun the script on every build.
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
}
