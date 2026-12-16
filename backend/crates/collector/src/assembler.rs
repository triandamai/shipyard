//! Multi-line and partial-chunk log coalescing for Docker container streams.
//!
//! Docker splits writes larger than ~16 KB into multiple `LogOutput` chunks,
//! and application runtimes frequently emit stack traces, panics, or pretty-printed
//! JSON objects across many consecutive `timestamps=true` lines. [`StreamFramer`]
//! stitches partial byte chunks into complete `\n`-terminated lines, and
//! [`LogAssembler`] merges multi-line blocks into single [`AssembledLog`] records.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use shipyard_observability::Stream;

pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_millis(150);
pub const MAX_MULTILINE_LINES: usize = 200;
pub const MAX_ASSEMBLED_BYTES: usize = 64 * 1024;

/// A logical log record ready for parsing, masking, and storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledLog {
    pub ts: DateTime<Utc>,
    pub stream: Stream,
    pub raw: String,
}

/// Reassembles fragmented byte chunks from Docker into complete `\n` lines.
#[derive(Debug, Default)]
pub struct StreamFramer {
    buf: Vec<u8>,
}

impl StreamFramer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append chunk bytes and extract every complete line delimited by `\n`.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        for (idx, &b) in self.buf.iter().enumerate() {
            if b == b'\n' {
                let slice = &self.buf[start..idx];
                let line = String::from_utf8_lossy(slice)
                    .trim_end_matches('\r')
                    .to_string();
                out.push(line);
                start = idx + 1;
            }
        }
        if start > 0 {
            self.buf.drain(..start);
        }
        out
    }

    /// Drain any trailing partial line at EOF.
    pub fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let line = String::from_utf8_lossy(&self.buf)
            .trim_end_matches('\r')
            .to_string();
        self.buf.clear();
        if line.is_empty() {
            None
        } else {
            Some(line)
        }
    }
}

#[derive(Debug)]
struct PendingLog {
    ts: DateTime<Utc>,
    lines: Vec<String>,
    total_bytes: usize,
    json_depth: i32,
    updated_at: Instant,
}

impl PendingLog {
    fn into_assembled(self, stream: Stream) -> AssembledLog {
        AssembledLog {
            ts: self.ts,
            stream,
            raw: self.lines.join("\n"),
        }
    }
}

/// Coalesces multi-line stack traces and formatted JSON blocks on a single stream.
pub struct LogAssembler {
    stream: Stream,
    idle_timeout: Duration,
    max_lines: usize,
    max_bytes: usize,
    pending: Option<PendingLog>,
}

impl LogAssembler {
    pub fn new(stream: Stream) -> Self {
        Self {
            stream,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            max_lines: MAX_MULTILINE_LINES,
            max_bytes: MAX_ASSEMBLED_BYTES,
            pending: None,
        }
    }

    pub fn with_limits(mut self, idle_timeout: Duration, max_lines: usize, max_bytes: usize) -> Self {
        self.idle_timeout = idle_timeout;
        self.max_lines = max_lines;
        self.max_bytes = max_bytes;
        self
    }

    /// Push one framed line (`msg`, timestamp already stripped) and return zero,
    /// one, or two completed [`AssembledLog`] records.
    pub fn push(&mut self, ts: DateTime<Utc>, msg: &str, now: Instant) -> Vec<AssembledLog> {
        let mut completed = Vec::new();
        let clean = msg.trim_end_matches('\r');

        if let Some(mut pending) = self.pending.take() {
            let trimmed = clean.trim();
            let starts_standalone_json = pending.json_depth == 0
                && trimmed.starts_with('{')
                && (json_depth_delta(trimmed) == 0 && trimmed.ends_with('}')
                    || !is_continuation_line(clean));

            let should_join = if starts_standalone_json {
                false
            } else if pending.json_depth > 0 {
                true
            } else if is_continuation_line(clean) {
                true
            } else {
                !starts_new_log_entry(clean)
                    && now.duration_since(pending.updated_at) <= Duration::from_millis(200)
                    && (pending.lines.len() > 1
                        || looks_like_traceback_start(pending.lines.first().map(String::as_str).unwrap_or("")))
            };

            if should_join
                && pending.lines.len() < self.max_lines
                && pending.total_bytes.saturating_add(clean.len() + 1) <= self.max_bytes
            {
                pending.json_depth = (pending.json_depth + json_depth_delta(clean)).max(0);
                pending.total_bytes += clean.len() + 1;
                pending.lines.push(clean.to_string());
                pending.updated_at = now;

                let reached_limit =
                    pending.lines.len() >= self.max_lines || pending.total_bytes >= self.max_bytes;
                let closed_json = trimmed.starts_with('}') && pending.json_depth == 0;

                if reached_limit || closed_json {
                    completed.push(pending.into_assembled(self.stream));
                } else {
                    self.pending = Some(pending);
                }
                return completed;
            } else {
                completed.push(pending.into_assembled(self.stream));
            }
        }

        let trimmed = clean.trim();
        let depth = json_depth_delta(trimmed).max(0);
        let is_complete_json = trimmed.starts_with('{') && trimmed.ends_with('}') && depth == 0;

        if is_complete_json || clean.len() >= self.max_bytes {
            completed.push(AssembledLog {
                ts,
                stream: self.stream,
                raw: clean.to_string(),
            });
            return completed;
        }

        self.pending = Some(PendingLog {
            ts,
            total_bytes: clean.len(),
            lines: vec![clean.to_string()],
            json_depth: if trimmed.starts_with('{') || trimmed.starts_with('[') {
                depth
            } else {
                0
            },
            updated_at: now,
        });

        completed
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.updated_at + self.idle_timeout)
    }

    pub fn flush_if_idle(&mut self, now: Instant) -> Option<AssembledLog> {
        let should_flush = self
            .pending
            .as_ref()
            .is_some_and(|p| now.duration_since(p.updated_at) >= self.idle_timeout);
        if should_flush {
            self.flush()
        } else {
            None
        }
    }

    pub fn flush(&mut self) -> Option<AssembledLog> {
        self.pending.take().map(|p| p.into_assembled(self.stream))
    }
}

fn json_depth_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            match ch {
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' | '[' => delta += 1,
            '}' | ']' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn is_continuation_line(line: &str) -> bool {
    if line.starts_with(' ') || line.starts_with('\t') {
        return true;
    }
    let trimmed = line.trim_start();
    const PREFIXES: [&str; 16] = [
        "at ",
        "Caused by:",
        "Suppressed:",
        "stack backtrace:",
        "note:",
        "help:",
        "...",
        "--->",
        "goroutine ",
        "File \"",
        "Traceback",
        "|",
        "^",
        "│",
        "├",
        "└",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
        || trimmed == "}"
        || trimmed == "},"
        || trimmed == "]"
        || trimmed == "],"
}

fn looks_like_traceback_start(first_line: &str) -> bool {
    first_line.contains("Traceback")
        || first_line.contains("Exception")
        || first_line.contains("Error:")
        || first_line.contains("panicked at")
        || first_line.contains("panic:")
}

fn starts_new_log_entry(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with('{')
        || t.starts_with('[')
        || t.starts_with("level=")
        || t.starts_with("lvl=")
        || t.starts_with("severity=")
        || t.starts_with("time=")
        || t.starts_with("ts=")
    {
        return true;
    }
    // RFC3339-like timestamp prefix: YYYY-MM-DD[T ]HH:MM
    let bytes = t.as_bytes();
    if bytes.len() >= 16
        && bytes[0..4].iter().all(|b| b.is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b'T' || bytes[10] == b' ')
        && bytes[13] == b':'
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stitches_partial_docker_chunks_across_frames() {
        let mut framer = StreamFramer::new();
        let part1 = b"2026-10-30T08:15:02Z hello ";
        let part2 = b"world across chunks\n2026-10-30T08:15:03Z second ";
        let part3 = b"line";

        assert!(framer.push_bytes(part1).is_empty());
        assert_eq!(
            framer.push_bytes(part2),
            vec!["2026-10-30T08:15:02Z hello world across chunks".to_string()]
        );
        assert!(framer.push_bytes(part3).is_empty());
        assert_eq!(
            framer.finish(),
            Some("2026-10-30T08:15:03Z second line".to_string())
        );
        assert_eq!(framer.finish(), None);
    }

    #[test]
    fn coalesces_stack_trace_into_single_log() {
        let mut asm = LogAssembler::new(Stream::Stderr);
        let t0 = Instant::now();
        let ts = Utc::now();

        assert!(asm.push(ts, "Traceback (most recent call last):", t0).is_empty());
        assert!(asm.push(ts, "  File \"app.py\", line 14, in handle", t0).is_empty());
        assert!(asm.push(ts, "    raise RuntimeError('boom')", t0).is_empty());
        assert!(asm.push(ts, "RuntimeError: boom", t0).is_empty());

        // Next fresh log flushes the entire stack trace as 1 AssembledLog.
        let out = asm.push(ts, r#"{"level":"info","msg":"recovered"}"#, t0 + Duration::from_millis(10));
        assert_eq!(out.len(), 2); // traceback + complete JSON immediately flushed!
        assert_eq!(
            out[0].raw,
            "Traceback (most recent call last):\n  File \"app.py\", line 14, in handle\n    raise RuntimeError('boom')\nRuntimeError: boom"
        );
        assert_eq!(out[1].raw, r#"{"level":"info","msg":"recovered"}"#);
    }

    #[test]
    fn coalesces_pretty_printed_json_into_single_log() {
        let mut asm = LogAssembler::new(Stream::Stdout);
        let t0 = Instant::now();
        let ts = Utc::now();

        assert!(asm.push(ts, "{", t0).is_empty());
        assert!(asm.push(ts, r#"  "level": "error","#, t0).is_empty());
        assert!(asm.push(ts, r#"  "msg": "timeout {braced}" "#, t0).is_empty());
        let out = asm.push(ts, "}", t0);
        assert_eq!(out.len(), 1);
        assert!(out[0].raw.starts_with('{'));
        assert!(out[0].raw.ends_with('}'));
        assert!(out[0].raw.contains("\"level\": \"error\""));
    }

    #[test]
    fn keeps_consecutive_normal_logs_separate() {
        let mut asm = LogAssembler::new(Stream::Stdout);
        let t0 = Instant::now();
        let ts = Utc::now();

        assert!(asm.push(ts, "INFO server booted on :8080", t0).is_empty());
        let out = asm.push(ts, "INFO healthcheck ready", t0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].raw, "INFO server booted on :8080");
        assert_eq!(asm.flush().unwrap().raw, "INFO healthcheck ready");
    }

    #[test]
    fn flushes_on_idle_timeout_and_max_lines() {
        let mut asm = LogAssembler::new(Stream::Stderr).with_limits(
            Duration::from_millis(50),
            3,
            MAX_ASSEMBLED_BYTES,
        );
        let t0 = Instant::now();
        let ts = Utc::now();

        assert!(asm.push(ts, "java.lang.Exception: fail", t0).is_empty());
        assert!(asm.push(ts, "    at Foo.bar(Foo.java:1)", t0).is_empty());
        // 3rd line hits max_lines = 3 and flushes immediately.
        let out = asm.push(ts, "    at Foo.main(Foo.java:9)", t0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].raw.lines().count(), 3);

        // Now test idle timeout.
        assert!(asm.push(ts, "standalone log", t0).is_empty());
        assert!(asm.flush_if_idle(t0 + Duration::from_millis(10)).is_none());
        let flushed = asm.flush_if_idle(t0 + Duration::from_millis(60)).unwrap();
        assert_eq!(flushed.raw, "standalone log");
    }
}
