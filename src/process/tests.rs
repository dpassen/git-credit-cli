use std::{
    env,
    io::{self, Write},
    process::{self, Command},
    thread,
    time::Duration,
};

use super::{ensure_success, output_with_input};

const PIPE_PAYLOAD: usize = 2 * 1024 * 1024;
const CHILD_MODE: &str = "GIT_CREDIT_TEST_CHILD_MODE";

fn child_command(mode: &str) -> Command {
    let mut command =
        Command::new(env::current_exe().expect("test executable should be available"));
    command
        .args(["--exact", "process::tests::child_fixture", "--nocapture"])
        .env(CHILD_MODE, mode);
    command
}

#[test]
fn child_fixture() {
    match env::var(CHILD_MODE).as_deref() {
        Ok("echo") => {
            // Bound the test if a regression leaves the child blocked on a full pipe.
            thread::spawn(|| {
                thread::sleep(Duration::from_secs(15));
                process::exit(124);
            });
            let mut stdout = io::stdout().lock();
            stdout.write_all(&vec![0; PIPE_PAYLOAD]).unwrap();
            stdout.flush().unwrap();
            io::stderr().write_all(&vec![b'e'; PIPE_PAYLOAD]).unwrap();
            io::copy(&mut io::stdin().lock(), &mut stdout).unwrap();
            stdout.flush().unwrap();
        }
        Ok("fail") => {
            eprintln!("child rejected the input");
            process::exit(1);
        }
        _ => {}
    }
}

#[test]
fn writes_input_while_draining_both_output_pipes() {
    let input = vec![0xff; PIPE_PAYLOAD];
    let output = output_with_input(&mut child_command("echo"), &input, "test child")
        .expect("input should be written and output captured");

    assert!(output.status.success());
    let start = output
        .stdout
        .iter()
        .position(|&byte| byte == 0)
        .expect("the child should write its output before reading stdin");
    let stdout = &output.stdout[start..];
    assert!(stdout[..PIPE_PAYLOAD].iter().all(|&byte| byte == 0));
    assert!(stdout[PIPE_PAYLOAD..].starts_with(&input));
    assert_eq!(output.stderr.len(), PIPE_PAYLOAD);
    assert!(output.stderr.iter().all(|&byte| byte == b'e'));
}

#[test]
fn reports_the_child_diagnostic_when_the_child_exits_early() {
    let input = vec![b'i'; PIPE_PAYLOAD];
    let output = output_with_input(&mut child_command("fail"), &input, "test child")
        .expect("the early exit should not be masked by the write error");
    let error = ensure_success(output, "test command failed").expect_err("the child should fail");

    assert_eq!(
        error.to_string(),
        "test command failed: child rejected the input"
    );
}

#[test]
fn reports_a_write_error_when_the_child_exits_successfully_without_reading() {
    let input = vec![b'i'; PIPE_PAYLOAD];
    let error = output_with_input(&mut child_command("ignore"), &input, "test child")
        .expect_err("the command's success should not hide an incomplete write");

    assert_eq!(error.to_string(), "failed to write stdin for test child");
}
