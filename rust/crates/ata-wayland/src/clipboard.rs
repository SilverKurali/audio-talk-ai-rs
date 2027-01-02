use std::process::Stdio;
use std::time::Duration;

use koe_copylite_core::{BRIDGE_INTERFACE, BRIDGE_OBJECT_PATH};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const CLIPBOARD_READ_TIMEOUT: Duration = Duration::from_secs(1);
const WL_PASTE_ARGS: &[&str] = &["--no-newline", "--type", "text"];

pub async fn clipboard_read() -> Result<String, String> {
    run_clipboard_read_cmd("wl-paste", WL_PASTE_ARGS, CLIPBOARD_READ_TIMEOUT).await
}

async fn run_clipboard_read_cmd(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("run {program}: {e}"))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("{program} timed out after {}ms", timeout.as_millis()))?
        .map_err(|e| format!("run {program}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{program} failed: {}", stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

const WL_COPY_CLIPBOARD_ARGS: &[&str] = &["--type", "text/plain;charset=utf-8"];
const WL_COPY_PRIMARY_ARGS: &[&str] = &["--primary", "--type", "text/plain;charset=utf-8"];

#[derive(Debug, PartialEq, Eq)]
enum CopyRoute {
    Done,
    Legacy,
}

fn copy_reply(result: zbus::Result<zbus::Message>) -> Result<CopyRoute, &'static str> {
    match result {
        Ok(message) => match message.body().deserialize::<bool>() {
            Ok(true) => Ok(CopyRoute::Done),
            Ok(false) => Err("桌面未接受此次复制，请从转写历史取回。"),
            Err(_) => Err("无法确认复制结果，请检查剪贴板。"),
        },
        // A lost reply does not imply a failed copy. Only retry if the
        // method was unavailable and could not have changed the clipboard.
        Err(zbus::Error::MethodError(name, _, _))
            if matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.UnknownMethod"
                    | "org.freedesktop.DBus.Error.UnknownObject"
                    | "org.freedesktop.DBus.Error.UnknownInterface"
                    | "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            ) =>
        {
            Ok(CopyRoute::Legacy)
        }
        Err(_) => Err("无法确认复制结果，请检查剪贴板。"),
    }
}

// A regular copy should preserve the user's selected code. Only the legacy
// Shift+Insert path below needs to take ownership of both Wayland selections.
pub(super) async fn copy_dictation(text: &str) -> Result<(), String> {
    let timeout = Duration::from_secs(2);
    if let Ok(Ok(bus)) = tokio::time::timeout(timeout, zbus::Connection::session()).await {
        let args = (text,);
        let request = bus.call_method(
            Some("org.gnome.Shell"),
            BRIDGE_OBJECT_PATH,
            Some(BRIDGE_INTERFACE),
            "CopyDictation",
            &args,
        );
        let reply = tokio::time::timeout(timeout, request)
            .await
            .map_err(|_| "复制回执超时，请检查剪贴板。")?;
        if copy_reply(reply)? == CopyRoute::Done {
            return Ok(());
        }
    }
    tokio::time::timeout(timeout, pipe_to_wl_copy(text, WL_COPY_CLIPBOARD_ARGS))
        .await
        .map_err(|_| "复制超时，请检查剪贴板。")?
}

pub async fn clipboard_write(text: &str) -> Result<(), String> {
    pipe_to_wl_copy(text, WL_COPY_CLIPBOARD_ARGS).await?;
    pipe_to_wl_copy(text, WL_COPY_PRIMARY_ARGS).await?;
    Ok(())
}

async fn pipe_to_wl_copy(text: &str, args: &[&str]) -> Result<(), String> {
    pipe_to_cmd("wl-copy", text, args).await
}

async fn pipe_to_cmd(program: &str, text: &str, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn {program}: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| format!("write {program} stdin: {e}"))?;
        stdin
            .shutdown()
            .await
            .map_err(|e| format!("close {program} stdin: {e}"))?;
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("wait {program}: {e}"))?;
    if !status.success() {
        return Err(format!("{program} exited with status {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_dictation_only_falls_back_when_the_method_is_missing() {
        use zbus::Message;
        let request = Message::method_call("/", "CopyDictation")
            .unwrap()
            .build(&("仅用于本地测试",))
            .unwrap();
        let reply = |accepted: bool| {
            Message::method_return(&request.header())
                .unwrap()
                .build(&(accepted,))
                .unwrap()
        };
        assert_eq!(copy_reply(Ok(reply(true))), Ok(CopyRoute::Done));
        assert!(copy_reply(Ok(reply(false))).is_err());
        assert!(copy_reply(Ok(request.clone())).is_err());
        let failure = |code: &str| {
            let msg = Message::error(
                &request.header(),
                format!("org.freedesktop.DBus.Error.{code}"),
            )
            .unwrap()
            .build(&("private content",))
            .unwrap();
            copy_reply(Err(zbus::Error::from(msg)))
        };
        for code in [
            "UnknownMethod",
            "UnknownObject",
            "UnknownInterface",
            "ServiceUnknown",
            "NameHasNoOwner",
        ] {
            assert_eq!(failure(code), Ok(CopyRoute::Legacy), "{code}");
        }
        for code in [
            "NoReply",
            "Timeout",
            "AccessDenied",
            "Failed",
            "InvalidArgs",
            "Disconnected",
        ] {
            let err = failure(code).unwrap_err();
            assert!(!err.contains("private content"), "{code}");
        }
    }

    #[test]
    fn wl_paste_requests_text_mime_type_only() {
        assert!(WL_PASTE_ARGS.contains(&"--no-newline"));
        let type_idx = WL_PASTE_ARGS
            .iter()
            .position(|&arg| arg == "--type")
            .expect("wl-paste must pass --type to avoid reading binary/image clipboards");
        let mime = WL_PASTE_ARGS
            .get(type_idx + 1)
            .copied()
            .expect("--type must have a MIME type argument");
        assert!(
            mime == "text" || mime.starts_with("text/plain"),
            "unexpected wl-paste --type value: {mime}"
        );
    }

    #[test]
    fn wl_copy_targets_both_clipboard_and_primary_utf8() {
        assert_eq!(
            WL_COPY_CLIPBOARD_ARGS,
            &["--type", "text/plain;charset=utf-8"]
        );
        assert_eq!(
            WL_COPY_PRIMARY_ARGS,
            &["--primary", "--type", "text/plain;charset=utf-8"]
        );
    }

    #[tokio::test]
    async fn clipboard_read_times_out_hung_owner() {
        let res = tokio::time::timeout(
            Duration::from_millis(300),
            run_clipboard_read_cmd("sh", &["-c", "sleep 5"], Duration::from_millis(50)),
        )
        .await
        .expect("run_clipboard_read_cmd should enforce its own timeout");
        let err = res.expect_err("hung clipboard command must fail with timeout");
        assert!(
            err.contains("timed out"),
            "expected timeout error, got: {err}"
        );
    }

    #[tokio::test]
    async fn clipboard_read_returns_text_and_propagates_failure() {
        let ok = run_clipboard_read_cmd(
            "sh",
            &["-c", "printf 'hello wayland'"],
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(ok, "hello wayland");

        let err = run_clipboard_read_cmd(
            "sh",
            &["-c", "echo 'No suitable type' >&2; exit 1"],
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(err.contains("No suitable type"));
    }

    #[tokio::test]
    async fn pipe_to_cmd_writes_stdin_and_handles_early_exit_error() {
        pipe_to_cmd("cat", "hello", &[]).await.unwrap();
        let err = pipe_to_cmd("sh", "hello", &["-c", "exit 1"])
            .await
            .unwrap_err();
        assert!(
            err.contains("exited with status") || err.contains("stdin"),
            "unexpected error: {err}"
        );
    }
}
