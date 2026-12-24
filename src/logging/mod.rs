//! Structured diagnostics, in-memory activity log ring buffer, and secret redaction.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, Registry};

const MAX_LOG_ENTRIES: usize = 250;

/// Single diagnostic log entry captured for the Activity / Logs screen.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub level: Level,
    pub target: String,
    pub message: String,
}

/// Bounded thread-safe ring buffer for recent diagnostic logs.
#[derive(Debug, Default)]
pub struct LogBuffer {
    entries: Mutex<VecDeque<LogEntry>>,
}

impl LogBuffer {
    pub fn push(&self, entry: LogEntry) {
        let mut guard = self.entries.lock().unwrap();
        if guard.len() >= MAX_LOG_ENTRIES {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    pub fn snapshot(&self, limit: usize) -> Vec<LogEntry> {
        let guard = self.entries.lock().unwrap();
        guard
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }
}

static GLOBAL_LOGS: OnceLock<Arc<LogBuffer>> = OnceLock::new();

/// Returns the shared global diagnostic ring buffer.
pub fn global_log_buffer() -> Arc<LogBuffer> {
    GLOBAL_LOGS
        .get_or_init(|| Arc::new(LogBuffer::default()))
        .clone()
}

struct RingBufferLayer {
    buffer: Arc<LogBuffer>,
}

#[derive(Default)]
struct MessageVisitor {
    message: String,
    extras: Vec<String>,
}

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.extras.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.extras.push(format!("{}={value}", field.name()));
        }
    }
}

impl<S: Subscriber> Layer<S> for RingBufferLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);

        let full_msg = if visitor.extras.is_empty() {
            visitor.message
        } else if visitor.message.is_empty() {
            visitor.extras.join(" ")
        } else {
            format!("{} ({})", visitor.message, visitor.extras.join(", "))
        };

        self.buffer.push(LogEntry {
            level: *meta.level(),
            target: meta.target().to_string(),
            message: full_msg,
        });
    }
}

/// Initializes structured logging with stdout formatting and the in-memory ring buffer.
///
/// Safe to call multiple times (e.g., across tests).
pub fn init() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("hearth_launcher=info,wgpu_core=warn,wgpu_hal=warn,naga=warn")
    });
    let buffer = global_log_buffer();

    let _ = Registry::default()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_target(true).compact())
        .with(RingBufferLayer { buffer })
        .try_init();
}

/// Redacts sensitive tokens from log/diagnostic strings.
pub fn redact_token(token: &str) -> &'static str {
    if token.is_empty() {
        "<empty>"
    } else {
        "<REDACTED>"
    }
}

/// Produces a diagnostic-safe copy of process arguments with secret values masked.
pub fn redact_launch_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut mask_next = false;
    for arg in args {
        if mask_next {
            out.push(String::from("<REDACTED>"));
            mask_next = false;
            continue;
        }
        if arg == "--accessToken" || arg == "--clientId" || arg == "--xuid" {
            mask_next = true;
        }
        out.push(arg.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_access_token_in_launch_args() {
        let args = vec![
            "--username".into(),
            "Steve".into(),
            "--accessToken".into(),
            "super-secret-jwt".into(),
            "--version".into(),
            "1.21.4".into(),
        ];
        let safe = redact_launch_args(&args);
        assert_eq!(safe[3], "<REDACTED>");
        assert_eq!(safe[1], "Steve");
    }
}
