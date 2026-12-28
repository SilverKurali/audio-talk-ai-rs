use std::collections::HashSet;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use ata_core::{AudioRecorder, AudioRecorderFactory};
use async_trait::async_trait;
use tokio::io::AsyncReadExt;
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

/// Parses WirePlumber `wpctl status` output (default on Fedora Workstation) to extract
/// audio source node IDs/names under the `Sources:` section.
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
        let cleaned = trimmed.trim_start_matches(['│', '├', '└', '─', ' ']);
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
            if let Some((id_part, _rest)) = item.split_once('.') {
                let id = id_part.trim();
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                    out.push(id.to_string());
                }
            }
        }
    }
    out
}

struct SubprocessRecorder {
    backend: String,
    gain: i32,
    child: Child,
    stdout: Option<ChildStdout>,
    pending_byte: Option<u8>,
}

impl SubprocessRecorder {
    fn align_and_apply_gain(&mut self, buf: &mut [u8], read_len: usize) -> usize {
        if read_len == 0 {
            return 0;
        }
        let mut total = read_len;
        if let Some(carry) = self.pending_byte.take() {
            if total < buf.len() {
                buf.copy_within(0..total, 1);
                buf[0] = carry;
                total += 1;
            } else {
                // Buffer completely full; shift last byte into pending_byte.
                let last = buf[total - 1];
                buf.copy_within(0..total - 1, 1);
                buf[0] = carry;
                self.pending_byte = Some(last);
            }
        }

        if total % 2 == 1 {
            let last = buf[total - 1];
            if self.pending_byte.is_none() {
                self.pending_byte = Some(last);
                total -= 1;
            }
        }

        apply_gain_s16le(&mut buf[..total], self.gain);
        total
    }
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
        if buf.len() < 2 {
            return Ok(0);
        }
        // Leave 1 byte headroom when we hold a carry byte so we never drop it.
        let max_read = if self.pending_byte.is_some() {
            buf.len() - 1
        } else {
            buf.len()
        };
        let n = stdout.read(&mut buf[..max_read]).await?;
        if n == 0 {
            return Ok(0);
        }
        Ok(self.align_and_apply_gain(buf, n))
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
            && let Ok(out) = std::process::Command::new(wpctl).arg("status").output()
            && out.status.success()
        {
            push_unique(
                &mut seen,
                &mut devices,
                parse_wpctl_sources(&String::from_utf8_lossy(&out.stdout)),
            );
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
 │  *   48. Built-in Audio Analog Stereo        [vol: 0.70]
 ├─ Sources:
 │  *   52. Built-in Audio Analog Stereo        [vol: 1.00]
 │      61. USB Condenser Microphone            [vol: 0.85]
 └─ Streams:
Video
";
        assert_eq!(parse_wpctl_sources(wpctl_out), vec!["52", "61"]);
    }
}
