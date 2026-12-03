use super::*;

#[tokio::test]
async fn native_cli_probe_closes_stdin_and_captures_independent_streams() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let endpoint = ResponsesFixture::bind().await.unwrap();
    let mut command = Command::new("/bin/bash");
    command.current_dir(run.root()).args([
        "--noprofile",
        "--norc",
        "-c",
        "if IFS= read -r line; then exit 41; fi\nprintf 'done\\n'\nprintf 'diagnostic\\n' >&2",
    ]);
    let output = run_probe(&run, endpoint.address(), &command).await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"done\n");
    assert_eq!(output.stderr, b"diagnostic\n");
}
