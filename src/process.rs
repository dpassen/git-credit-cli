use std::{
    io::Write,
    process::{Command, Output, Stdio},
    thread,
};

use anyhow::{Context, anyhow, bail};

pub(crate) fn output_with_input(
    command: &mut Command,
    input: &[u8],
    label: &str,
) -> anyhow::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to run {label}"))?;
    let mut stdin = child.stdin.take().expect("child stdin should be piped");

    thread::scope(|scope| {
        // Drain both output pipes while writing, in case the child writes before reading stdin.
        let writer = thread::Builder::new()
            .spawn_scoped(scope, move || stdin.write_all(input))
            .inspect_err(|_| {
                let _ = child.kill();
                let _ = child.wait();
            })
            .with_context(|| format!("failed to start stdin writer for {label}"))?;
        let output = child
            .wait_with_output()
            .with_context(|| format!("failed to wait for {label}"))?;
        let write_result = writer
            .join()
            .map_err(|_| anyhow!("stdin writer panicked for {label}"))?;
        // A failing child may close stdin early. Let the caller report its diagnostic.
        if output.status.success() {
            write_result.with_context(|| format!("failed to write stdin for {label}"))?;
        }
        Ok(output)
    })
}

pub(crate) fn ensure_success(output: Output, failure: &str) -> anyhow::Result<Output> {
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

#[cfg(test)]
mod tests;
