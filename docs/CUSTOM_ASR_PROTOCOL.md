# Koe External ASR Protocol v1 (`custom-command`)

Koe 允许通过本地可执行文件或脚本接入任意私有、自托管、实验性或第三方语音识别引擎，无需重新编译 Koe。
This document defines the stable **Koe External ASR Protocol v1** implemented by the `custom-command` provider in `ata-asr`.

---

## 1. Execution Model（执行模型）

Koe directly spawns your command via `exec` (`tokio::process::Command::new(&argv[0]).args(&argv[1..])`) — **never via `sh -c`**.

### Command Tokenization（命令分词规则）
- POSIX-style whitespace splitting with single quotes (`'...'`), double quotes (`"..."`), and backslash escapes (`\`).
- Quoted paths with spaces are supported:
  ```text
  "/home/my user/asr plugin.py" --model large-v3 {wav}
  ```
- Unclosed quotes, trailing backslashes, or empty commands are rejected before spawning.
- Shell operators (`|`, `;`, `&&`, `>`, `$VAR`, globs) are passed verbatim as literal arguments.

### Modes（运行模式）

| Mode | Trigger | Audio Input | Output Format | `{wav}` Placeholder |
|------|---------|-------------|---------------|---------------------|
| `wav_file` (default) | Spawned once after recording ends | Private `0600` temp RIFF/WAVE file (`KOE_AUDIO_WAV` & `{wav}`) | NDJSON on `stdout`, or plain-text fallback when no JSON events and exit code is `0` | Supported in arguments (e.g. `{wav}`, `--file={wav}`) |
| `pcm_stream` | Spawned at recording start | Raw PCM16LE mono 16 kHz streamed to `stdin`; EOF signals end of utterance | NDJSON on `stdout` (`partial`, `final`, `error`) | Rejected at config validation time |

---

## 2. Environment Variables（环境变量）

Koe injects the following variables into the child process. Fixed `KOE_*` protocol variables always take precedence over `extra_env`.

| Variable | Value / Format | Always Set? |
|----------|----------------|-------------|
| `KOE_PROTOCOL_VERSION` | `"1"` | Yes |
| `KOE_AUDIO_FORMAT` | `"pcm_s16le"` | Yes |
| `KOE_SAMPLE_RATE` | `"16000"` | Yes |
| `KOE_CHANNELS` | `"1"` | Yes |
| `KOE_LANGUAGE` | Locale hint (e.g. `"zh-CN"`, `"en-US"`, `"auto"`, or `""`) | Yes |
| `KOE_HOTWORDS_JSON` | JSON array of hotword strings (e.g. `["Koe","Wayland"]`) | Yes |
| `KOE_CONTEXT_PROMPT` | Optional domain/context prompt string (may be empty) | Yes |
| `KOE_ASR_API_KEY` | Configured secret `api_key` (never passed in `argv`) | Only when non-empty (removed otherwise) |
| `KOE_AUDIO_WAV` | Absolute path to temporary `0600` WAV file | `wav_file` mode only (removed in `pcm_stream`) |
| `KOE_TEST_MODE` | `"1"` during the UI "测试连接" connectivity probe (0.5s silent audio) | Probe only (removed during normal dictation) |

### Custom `extra_env`（附加环境变量）
In Koe config, `extra_env` accepts newline-separated `KEY=VALUE` lines:
- Blank lines and `#` comment lines are ignored.
- Lines missing `=` or containing whitespace in `KEY` are skipped.
- Values are trimmed after the **first** `=`, so base64 tokens (`TOKEN=abc==`) and URLs (`URL=https://host?a=1`) are preserved verbatim.
- `extra_env` is encrypted at rest in Koe's config file.

---

## 3. Output Protocol（标准输出协议）

Write UTF-8 lines to `stdout` and flush after each line (`flush=True` in Python). Write diagnostics/logs to `stderr` only.

### NDJSON Events（推荐）
Any non-empty line starting with `{` is parsed as a JSON object with a string `"type"` field:

1. **Partial transcript（流式中间结果）**
   ```json
   {"type":"partial","text":"正在识别"}
   ```
   Emits `AsrResult { is_final: false }` immediately.

2. **Final transcript（最终结果）**
   ```json
   {"type":"final","text":"你好，世界"}
   ```
   Emits `AsrResult { is_final: true }`. An empty `"text": ""` is valid (e.g. silence or `KOE_TEST_MODE=1`).

3. **Error（协议错误）**
   ```json
   {"type":"error","message":"invalid API key"}
   ```
   Terminates the child process and surfaces `message` as an `AsrError::Protocol`.

4. **Forward compatibility**: Valid JSON objects with an unknown string `"type"` are ignored so future protocol extensions remain backward-compatible. Malformed JSON starting with `{` or missing a string `"type"` fails with `AsrError::Protocol`.

### Plain-Text Fallback（纯文本回退，仅限 `wav_file` 模式）
In `wav_file` mode, if the process exits with code `0` and emits **no** JSON protocol lines on `stdout`, the trimmed `stdout` text is treated as the final transcript.

In `pcm_stream` mode, non-JSON lines on `stdout` are ignored.

---

## 4. Exit Codes, Limits & Lifecycle（退出码、限额与生命周期）

- **Exit code `0`**: Success (unless an `{"type":"error",...}` event was emitted).
- **Non-zero exit code**: Failure. Koe captures up to **512 bytes** of `stderr` (UTF-8 safe truncation) and returns it in the error message while draining any remaining `stderr` output so the child never deadlocks.
- **Stdout cap**: Hard limit of **1 MiB (1,048,576 bytes)**. Exceeding 1 MiB kills the child immediately and returns `AsrError::Protocol`.
- **Timeout**: Configured via `timeout_ms` (default `30000` ms, clamped to `3000..=120000` ms).
  - In `wav_file` mode, the timeout covers the entire subprocess run.
  - In `pcm_stream` mode, the timeout begins once `stdin` reaches EOF (waiting for final output), so long dictations are never cut off mid-speech.
  - Connectivity probes (`KOE_TEST_MODE=1`) cap timeout at `10000` ms.
- **Cancellation**: Calling `close()` (or dropping the client) immediately terminates (`kill_on_drop` / `SIGKILL`) and reaps the direct child PID. Because Koe kills only the direct child PID rather than a process group, wrapper scripts should use `exec` (or manage their own child process groups) so grandchildren are not orphaned on timeout or cancellation.

---

## 5. Security Notes（安全说明）

- **No shell injection**: Arguments are never interpreted by `/bin/sh`.
- **Private temp files**: In `wav_file` mode, temp WAV files are created atomically with `create_new(true)` and permissions `0o600` (owner read/write only), and automatically deleted via an RAII `Drop` guard on completion, error, timeout, or cancellation.
- **Secret isolation**: `api_key` is passed strictly through `KOE_ASR_API_KEY` (never `argv`, never logged in summaries).

---

## 6. Configuration Example（TOML 配置示例）

```toml
[[asr_providers]]
name = "My Local ASR"
type = "custom-command"
default = true
command = '"/home/user/bin/koe-asr-plugin.py" {wav}'
mode = "wav_file"          # or "pcm_stream"
api_key = ""               # passed via KOE_ASR_API_KEY
timeout_ms = 30000
extra_env = """
# Optional plugin settings
MODEL_NAME=large-v3-turbo
"""
```

---

## 7. Starter Templates（开发模板）

### Python 3（支持 `wav_file` + `pcm_stream` + `KOE_TEST_MODE=1`）

```python
#!/usr/bin/env python3
"""Koe External ASR Protocol v1 starter plugin (Python 3)."""

import json
import os
import sys


def emit(event_type: str, **payload: str) -> None:
    obj = {"type": event_type, **payload}
    print(json.dumps(obj, ensure_ascii=False), flush=True)


def transcribe_wav(wav_path: str, language: str, hotwords: list[str], api_key: str) -> str:
    # TODO: Replace with your model/API call.
    _ = (wav_path, language, hotwords, api_key)
    return ""


def main() -> int:
    if os.environ.get("KOE_PROTOCOL_VERSION") != "1":
        emit("error", message="unsupported KOE_PROTOCOL_VERSION")
        return 1

    language = os.environ.get("KOE_LANGUAGE", "")
    hotwords = json.loads(os.environ.get("KOE_HOTWORDS_JSON", "[]"))
    api_key = os.environ.get("KOE_ASR_API_KEY", "")
    wav_path = os.environ.get("KOE_AUDIO_WAV")

    # Fast self-check when the user clicks "Test Connection".
    if os.environ.get("KOE_TEST_MODE") == "1":
        emit("final", text="")
        return 0

    try:
        if wav_path:
            # wav_file mode
            text = transcribe_wav(wav_path, language, hotwords, api_key)
            emit("final", text=text)
            return 0

        # pcm_stream mode: read raw 16 kHz mono PCM16LE from stdin until EOF.
        buf = bytearray()
        while True:
            chunk = sys.stdin.buffer.read(6400)  # ~200 ms at 16 kHz mono PCM16
            if not chunk:
                break
            buf.extend(chunk)
            emit("partial", text=f"[received {len(buf)} bytes]")

        # TODO: Replace with real streaming final transcript.
        emit("final", text="")
        return 0
    except Exception as exc:
        emit("error", message=str(exc))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
```

Make it executable:
```bash
chmod +x /home/user/bin/koe-asr-plugin.py
```

### Bash（最小 `wav_file` 模板）

```bash
#!/usr/bin/env bash
set -euo pipefail

# Koe External ASR Protocol v1 (wav_file mode)
WAV_PATH="${KOE_AUDIO_WAV:-${1:-}}"

if [[ "${KOE_TEST_MODE:-0}" == "1" ]]; then
  echo '{"type":"final","text":""}'
  exit 0
fi

if [[ -z "${WAV_PATH}" || ! -f "${WAV_PATH}" ]]; then
  echo '{"type":"error","message":"missing KOE_AUDIO_WAV file"}'
  exit 1
fi

# Example: replace with whisper-cli or curl call.
# Plain-text stdout works as fallback when exit code is 0 and no JSON lines are emitted.
TEXT="$(whisper-cli -m /path/to/ggml-base.bin -f "${WAV_PATH}" --no-timestamps 2>/dev/null || true)"
printf '%s\n' "${TEXT}"
```

---

## 8. Quick Local Self-Test（本地自测）

```bash
# Test wav_file mode
KOE_PROTOCOL_VERSION=1 \
KOE_AUDIO_FORMAT=pcm_s16le \
KOE_SAMPLE_RATE=16000 \
KOE_CHANNELS=1 \
KOE_LANGUAGE=zh-CN \
KOE_HOTWORDS_JSON='["Koe"]' \
KOE_CONTEXT_PROMPT="" \
KOE_AUDIO_WAV=/tmp/sample.wav \
/home/user/bin/koe-asr-plugin.py /tmp/sample.wav

# Test pcm_stream mode
head -c 32000 /dev/zero | \
KOE_PROTOCOL_VERSION=1 \
KOE_AUDIO_FORMAT=pcm_s16le \
KOE_SAMPLE_RATE=16000 \
KOE_CHANNELS=1 \
/home/user/bin/koe-asr-plugin.py
```
