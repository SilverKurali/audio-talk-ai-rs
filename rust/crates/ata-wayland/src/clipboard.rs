use std::process::Stdio;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub async fn clipboard_read() -> Result<String, String> {
    let out = Command::new("wl-paste")
        .arg("--no-newline")
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("run wl-paste: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("wl-paste failed: {}", stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn clipboard_write(text: &str, include_primary: bool) -> Result<(), String> {
    pipe_to_wl_copy(text, &["--type", "text/plain;charset=utf-8"]).await?;
    if include_primary {
        pipe_to_wl_copy(text, &["--primary", "--type", "text/plain;charset=utf-8"]).await?;
    }
    Ok(())
}

async fn pipe_to_wl_copy(text: &str, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new("wl-copy")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn wl-copy: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| format!("write wl-copy stdin: {e}"))?;
        stdin
            .shutdown()
            .await
            .map_err(|e| format!("close wl-copy stdin: {e}"))?;
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("wait wl-copy: {e}"))?;
    if !status.success() {
        return Err(format!("wl-copy exited with status {status}"));
    }
    Ok(())
}
