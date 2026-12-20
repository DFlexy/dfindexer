//! Logs no mesmo formato do Python: `2025-01-01 12:00:00 INFO - mensagem` ou JSON
//! (`{"time","level","logger","message"}`).

use std::fmt::{self, Write as _};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// Mensagem do evento seguida dos campos extras (`chave=valor`).
#[derive(Default)]
struct MessageVisitor {
    message: String,
    extras: String,
}

impl Visit for MessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.extras, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.extras, " {}={value:?}", field.name());
        }
    }
}

struct PyFormat {
    json: bool,
}

impl<S, N> FormatEvent<S, N> for PyFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(&self, _ctx: &FmtContext<'_, S, N>, mut writer: Writer<'_>, event: &Event<'_>) -> fmt::Result {
        let meta = event.metadata();
        let level = match *meta.level() {
            Level::ERROR => "ERROR",
            Level::WARN => "WARNING",
            Level::INFO => "INFO",
            _ => "DEBUG",
        };
        let time = chrono::Local::now().format(TIME_FORMAT);
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let message = visitor.message + &visitor.extras;

        if self.json {
            let quote = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
            writeln!(
                writer,
                "{{\"time\":\"{time}\",\"level\":\"{level}\",\"logger\":{},\"message\":{}}}",
                quote(meta.target()),
                quote(&message)
            )
        } else {
            writeln!(writer, "{time} {level} - {message}")
        }
    }
}

/// `LOG_LEVEL`: 0 = debug, 1 = info, 2 = warning, 3 = error.
pub fn init(level: i64, format: &str) {
    let level = match level {
        0 => "debug",
        2 => "warn",
        3 => "error",
        _ => "info",
    };
    // Bibliotecas ficam em WARNING (como urllib3/requests/bs4 no Python); o nível vale para o projeto
    let filter = EnvFilter::new(format!("warn,dfindexer={level}"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .event_format(PyFormat { json: format == "json" })
        .init();
}

pub fn print_support_banner(format: &str) {
    if format != "console" {
        return;
    }
    let lines = [
        "===================================================",
        "                 💖 Apoie este projeto",
        "===================================================",
        " Este projeto e 100% independente e open-source.",
        " 💜 Seu apoio mantem o desenvolvimento ativo.",
        " 💰 NÃO PRECISA SER MUITO! QUALQUER VALOR AJUDA.",
        " >> APOIAR ESTE PROJETO:",
        " https://ko-fi.com/Y1E52CE1OA",
        "===================================================",
    ];
    for line in lines {
        println!("{line}");
    }
}

/// Primeira linha do erro, limitada a 100 caracteres (equivalente ao `format_error` do Python).
pub fn format_error(err: &dyn std::fmt::Display) -> String {
    let text = err.to_string();
    text.lines().next().unwrap_or("").chars().take(100).collect()
}
