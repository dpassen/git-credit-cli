use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use anyhow::{Context, bail};

use crate::model::{CommitInfo, Contributor, consolidate_contributors};

#[derive(Debug, Eq, PartialEq)]
pub struct Head {
    pub oid: String,
    pub reference: String,
}

fn run_git(dir: &Path, args: &[&str], failure: &str) -> anyhow::Result<Output> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .with_context(|| format!("failed to run git {}", args.join(" ")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();

        if stderr.is_empty() {
            bail!("{failure}");
        }

        bail!("{failure}: {stderr}");
    }

    Ok(output)
}

fn git_output_bytes(dir: &Path, args: &[&str], failure: &str) -> anyhow::Result<Vec<u8>> {
    Ok(run_git(dir, args, failure)?.stdout)
}

fn git_output(dir: &Path, args: &[&str], failure: &str) -> anyhow::Result<String> {
    let output = git_output_bytes(dir, args, failure)?;
    String::from_utf8(output)
        .with_context(|| format!("git {} returned invalid UTF-8", args.join(" ")))
}

fn git_output_lossy(dir: &Path, args: &[&str], failure: &str) -> anyhow::Result<String> {
    let output = git_output_bytes(dir, args, failure)?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn git_stdout(dir: &Path, args: &[&str], failure: &str) -> anyhow::Result<String> {
    git_output(dir, args, failure).map(|stdout| stdout.trim().to_owned())
}

pub fn inspect_head(dir: &Path) -> anyhow::Result<Head> {
    let inside_work_tree = git_stdout(
        dir,
        &["rev-parse", "--is-inside-work-tree"],
        "not inside a Git repository",
    )?;

    if inside_work_tree != "true" {
        bail!("not inside a Git working tree");
    }

    let reference = git_stdout(
        dir,
        &["symbolic-ref", "--quiet", "HEAD"],
        "HEAD is detached",
    )?;
    let oid = git_stdout(
        dir,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        "could not resolve HEAD to a commit",
    )?;

    Ok(Head { oid, reference })
}

pub fn ensure_head_unchanged(dir: &Path, expected: &Head) -> anyhow::Result<()> {
    let current_reference = git_stdout(
        dir,
        &["symbolic-ref", "--quiet", "HEAD"],
        "HEAD changed while picker was open",
    )?;
    let current_oid = git_stdout(
        dir,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        "HEAD changed while picker was open",
    )?;

    if current_reference != expected.reference || current_oid != expected.oid {
        bail!("HEAD changed while picker was open");
    }

    Ok(())
}

pub fn ensure_safe_state(dir: &Path, head_oid: &str) -> anyhow::Result<()> {
    if has_operation_marker(dir)? {
        bail!("another Git operation is in progress");
    }

    let output = Command::new("git")
        .args(["diff", "--cached", "--quiet", head_oid, "--"])
        .current_dir(dir)
        .output()
        .context("failed to inspect staged changes")?;

    match output.status.code() {
        Some(0) => Ok(()),
        Some(1) => bail!("staged changes are present"),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();

            if stderr.is_empty() {
                bail!("could not inspect staged changes");
            }

            bail!("could not inspect staged changes: {stderr}");
        }
    }
}

fn has_operation_marker(dir: &Path) -> anyhow::Result<bool> {
    const OPERATION_MARKERS: [&str; 6] = [
        "MERGE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "sequencer",
    ];
    const FAILURE: &str = "could not inspect Git operation state";

    let mut args = vec!["rev-parse"];
    for marker in OPERATION_MARKERS {
        args.extend(["--git-path", marker]);
    }
    let output = git_output(dir, &args, FAILURE)?;
    let paths: Vec<_> = output.lines().collect();
    if paths.len() == OPERATION_MARKERS.len()
        && paths
            .iter()
            .zip(OPERATION_MARKERS)
            .all(|(path, marker)| Path::new(path).file_name() == Some(marker.as_ref()))
    {
        return Ok(paths.iter().any(|path| dir.join(path).exists()));
    }

    // Paths are printed without quoting. If a path contains a newline,
    // resolve markers individually so we don't mistake it for multiple paths.
    for marker in OPERATION_MARKERS {
        let output = git_output(dir, &["rev-parse", "--git-path", marker], FAILURE)?;
        let path = output.trim_end_matches(['\r', '\n']);
        if Path::new(path).file_name() != Some(marker.as_ref()) {
            bail!("{FAILURE}: could not resolve {marker}");
        }
        if dir.join(path).exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn discover_contributors(dir: &Path, excluded_email: &str) -> anyhow::Result<Vec<Contributor>> {
    let excluded_email = excluded_email.trim();
    let output = git_output_lossy(
        dir,
        &["shortlog", "--summary", "--numbered", "--email", "--all"],
        "could not discover contributors",
    )?;

    Ok(consolidate_contributors(
        output
            .lines()
            .filter_map(parse_shortlog_line)
            .filter(|identity| !identity.email.eq_ignore_ascii_case(excluded_email)),
    ))
}

pub fn read_commit_info(dir: &Path, oid: &str) -> anyhow::Result<CommitInfo> {
    let output = git_output_bytes(
        dir,
        &[
            "show",
            "--no-patch",
            "--format=format:%aN%x00%aE%x00%B",
            oid,
        ],
        "could not read commit information",
    )?;
    let mut fields = output.splitn(3, |byte| *byte == b'\0');
    let author_name = fields.next().unwrap_or_default();
    let author_email = fields.next().unwrap_or_default();
    let Some(message) = fields.next() else {
        bail!("commit information is malformed");
    };

    if author_name.is_empty() || author_email.is_empty() {
        bail!("commit information is malformed");
    }

    Ok(CommitInfo {
        author_name: String::from_utf8_lossy(author_name).into_owned(),
        author_email: String::from_utf8_lossy(author_email).into_owned(),
        message: message.to_owned(),
    })
}

pub fn amend_head(dir: &Path, message: &[u8]) -> anyhow::Result<String> {
    let mut child = Command::new("git")
        .args([
            "commit",
            "--amend",
            "--only",
            "--allow-empty",
            "--file=-",
            "--cleanup=verbatim",
        ])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run git commit --amend")?;
    let write_result = child
        .stdin
        .take()
        .context("failed to open git commit --amend stdin")?
        .write_all(message);
    let output = child
        .wait_with_output()
        .context("failed to wait for git commit --amend")?;
    write_result.context("failed to write commit message to git commit --amend")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };

        if detail.is_empty() {
            bail!("could not amend HEAD");
        }

        bail!("could not amend HEAD: {detail}");
    }

    git_stdout(
        dir,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        "could not resolve amended HEAD",
    )
}

fn parse_shortlog_line(line: &str) -> Option<Contributor> {
    let (commits, identity) = line.split_once('\t')?;
    let commits = commits.trim().parse().ok()?;
    let (name, email) = identity.rsplit_once(" <")?;
    let email = email.strip_suffix('>')?;
    let name = name.trim();
    let email = email.trim();

    if name.is_empty() || email.is_empty() {
        return None;
    }

    Some(Contributor {
        name: name.to_owned(),
        email: email.to_owned(),
        commits,
    })
}

#[cfg(test)]
mod tests;
