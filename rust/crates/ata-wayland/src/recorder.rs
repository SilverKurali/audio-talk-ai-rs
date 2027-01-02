use std::collections::HashSet;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use ata_core::{AudioRecorder, AudioRecorderFactory};
use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, ChildStdout, Command};
use tracing::{debug, info};

use crate::env::find_in_path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderCommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub backend_name: String,
}

/// Multiplies signed 16-bit little-endian PCM samples by `gain`, clamping to `i16::MIN..=i16::MAX`.
/// Leaves any trailing odd byte untouched and is a no-op when `gain <= 1`.
pub fn apply_gain_s16le(pcm: &mut [u8], gain: i32) {
    if gain <= 1 {
        return;
    }
    let factor = i64::from(gain);
    let (chunks, _rem) = pcm.as_chunks_mut::<2>();
    for chunk in chunks {
        let sample = i16::from_le_bytes(*chunk);
        let amplified = (i64::from(sample) * factor)
            .clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        *chunk = amplified.to_le_bytes();
    }
}

fn is_alsa_device(device: &str) -> bool {
    device == "default"
        || device.starts_with("hw:")
        || device.starts_with("plughw:")
        || device.starts_with("default:")
        || device.starts_with("sysdefault:")
        || device.starts_with("front:")
        || device.starts_with("dsnoop:")
}

pub fn select_recorder_command(
    device: Option<&str>,
    has_pw_record: bool,
    has_arecord: bool,
) -> io::Result<RecorderCommandSpec> {
    let dev = device.map(str::trim).filter(|s| !s.is_empty());

    let use_arecord = match dev {
        Some(d) if is_alsa_device(d) => true,
        _ => !has_pw_record && has_arecord,
    };

    if use_arecord {
        if !has_arecord {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "ALSA device requested but `arecord` not found; install with: sudo dnf install alsa-utils",
            ));
        }
        let mut args = vec![
            "-r".to_string(),
            "16000".to_string(),
            "-f".to_string(),
            "S16_LE".to_string(),
            "-c".to_string(),
            "1".to_string(),
            "-t".to_string(),
            "raw".to_string(),
        ];
        if let Some(d) = dev {
            args.push("-D".to_string());
            args.push(d.to_string());
        }
        args.push("-".to_string());
        return Ok(RecorderCommandSpec {
            program: "arecord".to_string(),
            args,
            backend_name: "arecord".to_string(),
        });
    }

    if has_pw_record {
        let mut args = vec![
            "--rate".to_string(),
            "16000".to_string(),
            "--channels".to_string(),
            "1".to_string(),
            "--format".to_string(),
            "s16".to_string(),
            "--raw".to_string(),
        ];
        if let Some(d) = dev {
            args.push("--target".to_string());
            args.push(d.to_string());
        }
        args.push("-".to_string());
        return Ok(RecorderCommandSpec {
            program: "pw-record".to_string(),
            args,
            backend_name: "pw-record".to_string(),
        });
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no audio recorder found; install PipeWire utils (`sudo dnf install pipewire-utils`) or ALSA (`sudo dnf install alsa-utils`)",
    ))
}

pub fn parse_alsa_devices(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.starts_with("hw:")
                || line.starts_with("plughw:")
                || line.starts_with("default")
        })
        .map(ToString::to_string)
        .collect()
}

pub fn parse_pactl_sources(output: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in output.lines() {
        let mut cols = line.split_whitespace();
        let _id = cols.next();
        if let Some(name) = cols.next()
            && !name.ends_with(".monitor")
        {
            out.push(name.to_string());
        }
    }
    out
}

/// Parses WirePlumber `wpctl status -n` (or fallback `wpctl status`) output (default on Fedora Workstation)
/// to extract audio source `node.name` entries under the `Sources:` section, skipping `.monitor` sources.
pub fn parse_wpctl_sources(output: &str) -> Vec<String> {
    let mut in_audio = false;
    let mut in_sources = false;
    let mut out = Vec::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed == "Audio" {
            in_audio = true;
            in_sources = false;
            continue;
        }
        if in_audio && (trimmed == "Video" || trimmed == "Settings") {
            break;
        }
        if !in_audio {
            continue;
        }
        let cleaned = trimmed.trim_start_matches(['│', '├', '└', '─', '|', '`', '-', ' ']);
        if cleaned.ends_with("Sources:") {
            in_sources = true;
            continue;
        }
        if in_sources {
            if cleaned.is_empty()
                || cleaned.ends_with(':')
                || cleaned.starts_with("Filters:")
                || cleaned.starts_with("Streams:")
                || cleaned.starts_with("Sinks:")
            {
                if !cleaned.is_empty() {
                    in_sources = false;
                }
                continue;
            }
            let item = cleaned.trim_start_matches('*').trim();
            if let Some((id_part, rest)) = item.split_once('.') {
                let id = id_part.trim();
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                    let name = rest.split('[').next().unwrap_or(rest).trim();
                    if !name.is_empty() && !name.ends_with(".monitor") {
                        out.push(name.to_string());
                    }
                }
            }
        }
    }
    out
}

async fn read_aligned_chunk<R: AsyncRead + Unpin>(
    reader: &mut R,
    pending_byte: &mut Option<u8>,
    gain: i32,
    buf: &mut [u8],
) -> io::Result<usize> {
    if buf.len() < 2 {
        return Ok(0);
    }
    loop {
        // Cancel-safe: leave `pending_byte` untouched until `reader.read().await` completes
        // so cancelling a read before `stop()` never drops the carried byte.
        let (offset, dst) = if let Some(carry) = *pending_byte {
            buf[0] = carry;
            (1, &mut buf[1..])
        } else {
            (0, &mut buf[..])
        };

        let n = reader.read(dst).await?;
        if n == 0 {
            return Ok(0);
        }
        if offset == 1 {
            *pending_byte = None;
        }

        let mut total = offset + n;
        if total % 2 == 1 {
            *pending_byte = Some(buf[total - 1]);
            total -= 1;
        }
        if total > 0 {
            apply_gain_s16le(&mut buf[..total], gain);
            return Ok(total);
        }
        // Only happens when `pending_byte` was None and `n == 1`; loop for another byte
        // so `Ok(0)` exclusively represents true pipe EOF.
    }
}

struct SubprocessRecorder {
    backend: String,
    gain: i32,
    child: Child,
    stdout: Option<ChildStdout>,
    pending_byte: Option<u8>,
}

#[async_trait]
impl AudioRecorder for SubprocessRecorder {
    fn backend_name(&self) -> &str {
        &self.backend
    }

    async fn read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(stdout) = self.stdout.as_mut() else {
            return Ok(0);
        };
        read_aligned_chunk(stdout, &mut self.pending_byte, self.gain, buf).await
    }

    async fn stop(mut self: Box<Self>) -> io::Result<Vec<u8>> {
        if let Some(pid) = self.child.id() {
            // Send SIGINT so pw-record / arecord flush cleanly before exiting.
            // SAFETY: pid comes from a live child process owned by this struct.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGINT);
            }
        } else {
            let _ = self.child.start_kill();
        }

        let mut remaining = Vec::new();
        if let Some(carry) = self.pending_byte.take() {
            remaining.push(carry);
        }

        if let Some(mut stdout) = self.stdout.take() {
            let drain = async {
                let mut tmp = [0u8; 1024];
                while let Ok(n) = stdout.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    remaining.extend_from_slice(&tmp[..n]);
                }
            };
            let _ = tokio::time::timeout(Duration::from_millis(400), drain).await;
        }

        match tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await {
            Ok(_) => {}
            Err(_) => {
                let _ = self.child.kill().await;
            }
        }

        // Trim any trailing odd byte so downstream ASR always gets aligned s16le frames.
        if remaining.len() % 2 == 1 {
            remaining.pop();
        }
        apply_gain_s16le(&mut remaining, self.gain);
        debug!(backend = %self.backend, remaining_bytes = remaining.len(), "recorder stopped");
        Ok(remaining)
    }
}

#[derive(Debug, Default, Clone)]
pub struct WaylandRecorderFactory;

impl AudioRecorderFactory for WaylandRecorderFactory {
    fn start(&self, device: Option<&str>, gain: i32) -> io::Result<Box<dyn AudioRecorder>> {
        let has_pw = find_in_path("pw-record").is_some();
        let has_alsa = find_in_path("arecord").is_some();
        let spec = select_recorder_command(device, has_pw, has_alsa)?;

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take();
        info!(backend = %spec.backend_name, ?device, gain, "recording started");

        Ok(Box::new(SubprocessRecorder {
            backend: spec.backend_name,
            gain: gain.max(1),
            child,
            stdout,
            pending_byte: None,
        }))
    }

    fn list_devices(&self) -> io::Result<Vec<String>> {
        let mut seen = HashSet::new();
        let mut devices = Vec::new();
        let push_unique = |seen: &mut HashSet<String>, devices: &mut Vec<String>, items: Vec<String>| {
            for item in items {
                if seen.insert(item.clone()) {
                    devices.push(item);
                }
            }
        };

        if let Some(pactl) = find_in_path("pactl")
            && let Ok(out) = std::process::Command::new(pactl)
                .args(["list", "short", "sources"])
                .output()
            && out.status.success()
        {
            push_unique(
                &mut seen,
                &mut devices,
                parse_pactl_sources(&String::from_utf8_lossy(&out.stdout)),
            );
        }

        if devices.is_empty()
            && let Some(wpctl) = find_in_path("wpctl")
        {
            let wpctl_out = std::process::Command::new(&wpctl)
                .args(["status", "-n"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .or_else(|| {
                    std::process::Command::new(&wpctl)
                        .arg("status")
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                });
            if let Some(out) = wpctl_out {
                push_unique(
                    &mut seen,
                    &mut devices,
                    parse_wpctl_sources(&String::from_utf8_lossy(&out.stdout)),
                );
            }
        }

        if let Some(arecord) = find_in_path("arecord")
            && let Ok(out) = std::process::Command::new(arecord).arg("-L").output()
            && out.status.success()
        {
            push_unique(
                &mut seen,
                &mut devices,
                parse_alsa_devices(&String::from_utf8_lossy(&out.stdout)),
            );
        }

        Ok(devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Explicit hardware check only. Consume raw audio in memory, never write,
    // transcribe, or print the microphone stream.
    #[tokio::test]
    #[ignore = "uses the machine's default microphone for one second"]
    async fn live_microphone_levels() {
        let mut recorder = WaylandRecorderFactory.start(None, 1).unwrap();
        let backend = recorder.backend_name().to_string();
        let mut block = [0_u8; 640];
        let (mut count, mut squares, mut peak, mut clipped) = (0, 0_u64, 0, 0);
        let deadline = std::time::Duration::from_secs(4);
        let captured = tokio::time::timeout(deadline, async {
            while count < 16_000 {
                let len = recorder.read_chunk(&mut block).await.unwrap();
                assert!(len > 0 && len.is_multiple_of(2));
                for pair in block[..len].chunks_exact(2) {
                    let amplitude = i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs();
                    count += 1;
                    squares += u64::from(amplitude).pow(2);
                    peak = peak.max(amplitude);
                    clipped += u32::from(amplitude >= 32_767);
                }
            }
        })
        .await;
        drop(recorder.stop().await.unwrap());
        captured.expect("no complete second of microphone audio");
        let rms = (squares as f64 / f64::from(count)).sqrt();
        eprintln!("{backend}: {count} samples, peak {peak}, RMS {rms:.2}, clipped {clipped}");
        assert!(peak > 0 && clipped < count, "silent or saturated input");
    }

    #[test]
    fn apply_gain_clamps_extremes_and_handles_odd_length_safely() {
        let mut buf = vec![0x00, 0x40, 0x00, 0xC0, 0x7F];
        apply_gain_s16le(&mut buf, 4);
        assert_eq!(buf, vec![0xFF, 0x7F, 0x00, 0x80, 0x7F]);

        let mut noop = vec![0x00, 0x40, 0x00, 0xC0];
        let orig = noop.clone();
        apply_gain_s16le(&mut noop, 1);
        assert_eq!(noop, orig);
        apply_gain_s16le(&mut noop, 0);
        assert_eq!(noop, orig);
        apply_gain_s16le(&mut noop, -3);
        assert_eq!(noop, orig);
    }

    #[test]
    fn backend_selection_routes_alsa_device_to_arecord_and_defaults_to_pw_record() {
        let alsa = select_recorder_command(Some("hw:1,0"), true, true).unwrap();
        assert_eq!(alsa.program, "arecord");
        assert_eq!(
            alsa.args,
            vec![
                "-r", "16000", "-f", "S16_LE", "-c", "1", "-t", "raw", "-D", "hw:1,0", "-"
            ]
        );

        let pw = select_recorder_command(None, true, true).unwrap();
        assert_eq!(pw.program, "pw-record");
        assert_eq!(
            pw.args,
            vec!["--rate", "16000", "--channels", "1", "--format", "s16", "--raw", "-"]
        );

        let pw_dev = select_recorder_command(Some("alsa_input.usb-mic"), true, true).unwrap();
        assert_eq!(pw_dev.program, "pw-record");
        assert!(pw_dev.args.contains(&"--target".to_string()));
        assert!(pw_dev.args.contains(&"alsa_input.usb-mic".to_string()));
    }

    #[test]
    fn parse_alsa_and_pactl_device_lists() {
        let alsa_out = "\
null
    Discard all samples
default
    Default ALSA Output
hw:CARD=PCH,DEV=0
    HDA Intel PCH
plughw:CARD=USB,DEV=0
    USB Microphone
";
        assert_eq!(
            parse_alsa_devices(alsa_out),
            vec!["default", "hw:CARD=PCH,DEV=0", "plughw:CARD=USB,DEV=0"]
        );

        let pactl_out = "\
42\talsa_output.pci-0000_00_1f.3.analog-stereo.monitor\tPipeWire\ts32le 2ch 48000Hz\tIDLE
43\talsa_input.pci-0000_00_1f.3.analog-stereo\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED
58\talsa_input.usb-Blue_Microphones-00.mono-fallback\tPipeWire\ts16le 1ch 48000Hz\tRUNNING
";
        assert_eq!(
            parse_pactl_sources(pactl_out),
            vec![
                "alsa_input.pci-0000_00_1f.3.analog-stereo",
                "alsa_input.usb-Blue_Microphones-00.mono-fallback",
            ]
        );

        let wpctl_out = "\
Audio
 ├─ Sinks:
 │  *   48. alsa_output.pci-0000_00_1f.3.analog-stereo [vol: 0.70]
 ├─ Sources:
 │  *   52. alsa_input.pci-0000_00_1f.3.analog-stereo  [vol: 1.00]
 │      61. alsa_input.usb-Blue_Microphones-00.mono-fallback [vol: 0.85 MUTED]
 │      62. alsa_output.pci-0000_00_1f.3.analog-stereo.monitor [vol: 1.00]
 └─ Streams:
Video
";
        assert_eq!(
            parse_wpctl_sources(wpctl_out),
            vec![
                "alsa_input.pci-0000_00_1f.3.analog-stereo",
                "alsa_input.usb-Blue_Microphones-00.mono-fallback",
            ]
        );

        let wpctl_ascii = "\
Audio
 |- Sources:
 |  *   52. alsa_input.pci-0000_00_1f.3.analog-stereo [vol: 1.00]
 |      61. alsa_input.usb-Mic_One.mono
 `- Streams:
Video
";
        assert_eq!(
            parse_wpctl_sources(wpctl_ascii),
            vec![
                "alsa_input.pci-0000_00_1f.3.analog-stereo",
                "alsa_input.usb-Mic_One.mono",
            ]
        );
    }

    fn spawn_cat_recorder(gain: i32) -> (Box<SubprocessRecorder>, tokio::process::ChildStdin) {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn cat for recorder test");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take();
        let rec = Box::new(SubprocessRecorder {
            backend: "cat-test".to_string(),
            gain,
            child,
            stdout,
            pending_byte: None,
        });
        (rec, stdin)
    }

    #[tokio::test]
    async fn read_chunk_loops_across_one_byte_reads_instead_of_returning_false_eof() {
        use tokio::io::AsyncWriteExt;

        let (mut rec, mut stdin) = spawn_cat_recorder(2);

        // Write 1 byte first, then the second byte shortly after.
        stdin.write_all(&[0x00]).await.unwrap();
        stdin.flush().await.unwrap();

        let writer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            stdin.write_all(&[0x01]).await.unwrap();
            stdin.flush().await.unwrap();
            // Keep stdin open briefly so read_chunk sees data, not EOF.
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(stdin);
        });

        let mut buf = [0u8; 64];
        let n = rec.read_chunk(&mut buf).await.unwrap();
        assert_eq!(
            n, 2,
            "1-byte read must loop for next byte instead of returning Ok(0) EOF"
        );
        // Sample 0x0100 (256) * gain 2 = 0x0200 (512).
        assert_eq!(&buf[..2], &[0x00, 0x02]);

        let _ = rec.stop().await.unwrap();
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn read_chunk_preserves_alignment_with_odd_buffer_len_and_carry() {
        use tokio::io::AsyncWriteExt;

        let (mut rec, mut stdin) = spawn_cat_recorder(2);

        // 4 samples = 8 bytes: 100, 200, 300, 400
        let samples: [i16; 4] = [100, 200, 300, 400];
        let mut raw = Vec::new();
        for s in samples {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        // Write 3 bytes (creates carry), then remaining 5 bytes.
        stdin.write_all(&raw[..3]).await.unwrap();
        stdin.flush().await.unwrap();

        let mut out = Vec::new();
        // Odd buffer size 5 triggers the carry + full odd-len buffer case!
        let mut odd_buf = [0u8; 5];
        let n1 = rec.read_chunk(&mut odd_buf).await.unwrap();
        assert_eq!(n1 % 2, 0, "returned chunk length must always be even");
        assert_eq!(n1, 2);
        out.extend_from_slice(&odd_buf[..n1]);

        stdin.write_all(&raw[3..]).await.unwrap();
        stdin.shutdown().await.unwrap();
        drop(stdin);

        loop {
            let n = rec.read_chunk(&mut odd_buf).await.unwrap();
            assert_eq!(n % 2, 0, "returned chunk length must always be even");
            if n == 0 {
                break;
            }
            out.extend_from_slice(&odd_buf[..n]);
        }

        let got: Vec<i16> = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();
        assert_eq!(got, vec![200, 400, 600, 800]);
        let _ = rec.stop().await.unwrap();
    }

    #[tokio::test]
    async fn stop_combines_pending_carry_byte_with_drained_stdout_and_trims_odd_tail() {
        use tokio::io::AsyncWriteExt;

        let (mut rec, mut stdin) = spawn_cat_recorder(3);

        // Write all 5 bytes atomically (<= PIPE_BUF) and close stdin so `cat` writes
        // all 5 bytes to the stdout pipe before exiting.
        let s0 = 100i16.to_le_bytes();
        let s1 = 200i16.to_le_bytes();
        stdin
            .write_all(&[s0[0], s0[1], s1[0], s1[1], 0xAA])
            .await
            .unwrap();
        stdin.shutdown().await.unwrap();
        drop(stdin);

        // Read with a 3-byte buffer so read_chunk gets [s0[0], s0[1], s1[0]], returns 2 bytes,
        // and leaves s1[0] in pending_byte while [s1[1], 0xAA] remain buffered in stdout.
        let mut buf = [0u8; 3];
        let n = rec.read_chunk(&mut buf).await.unwrap();
        assert_eq!(n, 2);
        assert_eq!(i16::from_le_bytes([buf[0], buf[1]]), 300);
        assert_eq!(rec.pending_byte, Some(s1[0]));

        let rem = rec.stop().await.unwrap();
        assert_eq!(
            rem.len(),
            2,
            "must combine carried byte + s1[1] and drop odd tail"
        );
        assert_eq!(i16::from_le_bytes([rem[0], rem[1]]), 600);
    }

    #[tokio::test]
    async fn read_chunk_returns_eof_after_lone_trailing_byte() {
        use tokio::io::AsyncWriteExt;

        let (mut rec, mut stdin) = spawn_cat_recorder(2);
        stdin.write_all(&[0x42]).await.unwrap();
        stdin.shutdown().await.unwrap();
        drop(stdin);

        let mut buf = [0u8; 64];
        let n = rec.read_chunk(&mut buf).await.unwrap();
        assert_eq!(n, 0, "true pipe EOF after lone byte must return Ok(0)");
        let rem = rec.stop().await.unwrap();
        assert!(rem.is_empty());
    }

    #[tokio::test]
    async fn read_aligned_chunk_handles_arbitrary_odd_splits_min_buf_and_cancel_safety() {
        use std::collections::VecDeque;
        use std::future::Future;
        use std::pin::Pin;
        use std::task::{Context, Poll, Waker};
        use tokio::io::ReadBuf;

        struct ChunkedReader {
            chunks: VecDeque<Vec<u8>>,
            pend_on_empty: bool,
        }

        impl AsyncRead for ChunkedReader {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                let Some(mut front) = self.chunks.pop_front() else {
                    return if self.pend_on_empty {
                        Poll::Pending
                    } else {
                        Poll::Ready(Ok(()))
                    };
                };
                let take = front.len().min(buf.remaining());
                buf.put_slice(&front[..take]);
                if take < front.len() {
                    self.chunks.push_front(front.split_off(take));
                }
                Poll::Ready(Ok(()))
            }
        }

        // 5 samples including extremes to verify gain clamping across split sample bytes:
        let samples: [i16; 5] = [100, 20000, -20000, 300, -400];
        let mut raw = Vec::new();
        for s in samples {
            raw.extend_from_slice(&s.to_le_bytes());
        }

        // Split 10 bytes into awkward chunks: [1, 1, 3, 1, 1, 3]
        let mut reader = ChunkedReader {
            chunks: VecDeque::from(vec![
                raw[0..1].to_vec(),
                raw[1..2].to_vec(),
                raw[2..5].to_vec(),
                raw[5..6].to_vec(),
                raw[6..7].to_vec(),
                raw[7..10].to_vec(),
            ]),
            pend_on_empty: false,
        };
        let mut pending = None;
        let mut out = Vec::new();
        // Minimum 2-byte buffer and odd 5-byte buffer interleaved
        let mut use_odd = false;
        loop {
            let n = if use_odd {
                let mut buf = [0u8; 5];
                let n = read_aligned_chunk(&mut reader, &mut pending, 4, &mut buf)
                    .await
                    .unwrap();
                assert_eq!(n % 2, 0);
                out.extend_from_slice(&buf[..n]);
                n
            } else {
                let mut buf = [0u8; 2];
                let n = read_aligned_chunk(&mut reader, &mut pending, 4, &mut buf)
                    .await
                    .unwrap();
                assert_eq!(n % 2, 0);
                out.extend_from_slice(&buf[..n]);
                n
            };
            use_odd = !use_odd;
            if n == 0 {
                break;
            }
        }

        let got: Vec<i16> = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();
        assert_eq!(got, vec![400, i16::MAX, i16::MIN, 1200, -1600]);
        assert_eq!(pending, None);

        // Verify cancel safety: dropping an in-flight read_aligned_chunk preserves `pending_byte`.
        let mut pending_reader = ChunkedReader {
            chunks: VecDeque::new(),
            pend_on_empty: true,
        };
        let mut pending_carry = Some(0x7Bu8);
        let mut buf = [0u8; 8];
        {
            let fut = read_aligned_chunk(&mut pending_reader, &mut pending_carry, 2, &mut buf);
            let mut fut = std::pin::pin!(fut);
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
        }
        assert_eq!(
            pending_carry,
            Some(0x7B),
            "cancelling read_aligned_chunk while awaiting next read must preserve pending_byte"
        );
    }
}
