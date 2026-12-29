use std::{path::Path, process::Command};

use crate::{
    model::Contributor,
    process::{ensure_success, output_with_input},
};

pub(crate) fn prepare_message(
    dir: &Path,
    message: &[u8],
    contributors: &[&Contributor],
) -> anyhow::Result<Vec<u8>> {
    if contributors.is_empty() {
        return Ok(message.to_owned());
    }

    let mut command = Command::new("git");
    command
        .arg("interpret-trailers")
        .arg("--no-in-place")
        .current_dir(dir);

    for contributor in contributors {
        command.arg("--trailer").arg(format!(
            "Co-authored-by: {} <{}>",
            contributor.name, contributor.email
        ));
    }

    let output = output_with_input(&mut command, message, "git interpret-trailers")?;
    Ok(ensure_success(output, "could not prepare commit message")?.stdout)
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::prepare_message;
    use crate::model::Contributor;

    #[test]
    fn prepares_a_message_outside_a_git_repository() {
        let dir = tempdir().expect("temporary directory should be created");
        let alice = Contributor {
            name: "Alice".to_owned(),
            email: "alice@example.com".to_owned(),
            commits: 1,
        };

        let prepared = prepare_message(dir.path(), b"Subject\n", &[&alice])
            .expect("message should be prepared");

        assert_eq!(
            prepared,
            b"Subject\n\nCo-authored-by: Alice <alice@example.com>\n"
        );
    }
}
