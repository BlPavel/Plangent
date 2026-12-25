//! Integration tests of the command runner on the real process tree.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use plangent_commands::{CommandCancellation, CommandRequest, Commands};
use tokio::sync::watch;

struct TestCancellation {
    cancelled: AtomicBool,
    sender: watch::Sender<bool>,
}

impl TestCancellation {
    fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self {
            cancelled: AtomicBool::new(false),
            sender,
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.sender.send_replace(true);
    }
}

impl CommandCancellation for TestCancellation {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let mut receiver = self.sender.subscribe();
        Box::pin(async move {
            let _ = receiver.wait_for(|value| *value).await;
        })
    }
}

fn request(command: String, timeout_ms: u64) -> CommandRequest {
    CommandRequest {
        owner: "integration".to_string(),
        command,
        cwd: std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        env: HashMap::new(),
        heavy: false,
        timeout_ms,
        queue_timeout_ms: None,
        max_chars: None,
        slot_limit: 0,
    }
}

/// Writes a script that spawns a descendant process which keeps appending to a
/// heartbeat file. A surviving descendant keeps growing the file.
fn spawn_tree_command(directory: &Path) -> (String, PathBuf) {
    fs::create_dir_all(directory).unwrap();
    let heartbeat = directory.join("heartbeat.txt");
    let heartbeat_literal =
        serde_json::to_string(&heartbeat.to_string_lossy().into_owned()).unwrap();
    let child_code = format!(
        "setInterval(() => require('node:fs').appendFileSync({heartbeat_literal}, 'x'), 40)"
    );
    let child_code_literal = serde_json::to_string(&child_code).unwrap();
    let script = format!(
        "const {{ spawn }} = require('node:child_process');\n\
         const child = spawn(process.execPath, ['-e', {child_code_literal}], {{ stdio: 'ignore' }});\n\
         child.on('error', () => process.exit(2));\n\
         setInterval(() => {{}}, 1000);\n"
    );
    let script_path = directory.join("spawn_tree.cjs");
    fs::write(&script_path, script).unwrap();
    (format!("node \"{}\"", script_path.display()), heartbeat)
}

async fn wait_for_heartbeat(path: &Path) {
    for _ in 0..500 {
        if fs::metadata(path)
            .map(|meta| meta.len() > 0)
            .unwrap_or(false)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("descendant process did not start writing heartbeat");
}

async fn assert_heartbeat_stops(path: &Path) {
    let before = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(350)).await;
    let after = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    assert_eq!(
        after, before,
        "descendant process must be stopped with the command"
    );
}

#[tokio::test]
async fn timeout_and_cancellation_stop_the_real_process_tree() {
    // `Commands::new` clears its default log directory in the process temp
    // folder; isolate this test from the outer test runner's temp files.
    let isolated_temp = tempfile::tempdir().unwrap();
    std::env::set_var("TEMP", isolated_temp.path());
    std::env::set_var("TMP", isolated_temp.path());
    let commands = Arc::new(Commands::new());

    let timeout_dir = isolated_temp.path().join("timeout");
    let (timeout_command, timeout_heartbeat) = spawn_tree_command(&timeout_dir);
    let timed_out = tokio::spawn({
        let commands = Arc::clone(&commands);
        async move {
            commands
                .run_command(
                    request(timeout_command, 1_500),
                    Arc::new(TestCancellation::new()),
                )
                .await
                .expect("timed out command result")
        }
    });
    wait_for_heartbeat(&timeout_heartbeat).await;
    let timed_out = timed_out.await.unwrap();
    assert!(timed_out.timed_out);
    assert!(!timed_out.cancelled);
    assert_heartbeat_stops(&timeout_heartbeat).await;

    let cancel_dir = isolated_temp.path().join("cancel");
    let (cancel_command, cancel_heartbeat) = spawn_tree_command(&cancel_dir);
    let cancellation = Arc::new(TestCancellation::new());
    let running = tokio::spawn({
        let commands = Arc::clone(&commands);
        let cancellation = Arc::clone(&cancellation);
        async move {
            commands
                .run_command(request(cancel_command, 30_000), cancellation)
                .await
                .expect("cancelled command result")
        }
    });
    wait_for_heartbeat(&cancel_heartbeat).await;
    cancellation.cancel();
    let cancelled = running.await.unwrap();
    assert!(cancelled.cancelled);
    assert!(!cancelled.timed_out);
    assert_heartbeat_stops(&cancel_heartbeat).await;
}
