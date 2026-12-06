//! `tracing` のイベントを libwebrtc のログ出力へ転送する
//!
//! `zakuro` と共有クレート (`zakuro-core`) のログは `tracing` で出す。このバイナリは
//! libwebrtc のログ sink に合わせる必要があるため、カスタム [`Layer`] で tracing の
//! イベントを `shiguredo_webrtc::log::print` へ渡す。時刻・スレッド・ファイル名の
//! 表示は libwebrtc の sink が付けるため、ここではログ本文と発生元だけを転送する。

use std::fmt;

use shiguredo_webrtc::log::{Severity, print};
use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

/// libwebrtc のログ出力へ転送する Layer
struct WebRtcLayer {
    /// 転送する最大レベル (`None` ならすべて抑制する)
    max_level: Option<Level>,
}

impl<S: Subscriber> Layer<S> for WebRtcLayer {
    fn enabled(&self, metadata: &Metadata<'_>, _ctx: Context<'_, S>) -> bool {
        // zakuro のクレートからの記録だけを転送する。グローバルな subscriber を立てると
        // 依存クレートの tracing イベントも拾ってしまい、従来は出ていなかったログが
        // 混ざるため、target で絞る
        if !metadata.target().starts_with("zakuro") {
            return false;
        }
        // `--log-level` で設定した最大レベルで絞り込む
        // (libwebrtc 側の min_severity とは別に、共有クレートのログにも同じ基準を適用する)
        match self.max_level {
            Some(max_level) => *metadata.level() <= max_level,
            None => false,
        }
    }

    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        // `rtc_log_*` マクロと同じ `crate::file.rs` 形式にする。tracing の Metadata には
        // モジュールパス (target) とファイルパスが入っているため、target の先頭
        // (クレート名) とファイル名を組み合わせる
        let file = format_file(metadata.target(), metadata.file().unwrap_or("unknown"));
        print(
            severity_for(*metadata.level()),
            &file,
            metadata.line().unwrap_or(0) as i32,
            &visitor.message,
        );
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        // `None` のときはイベントを生成しない
        Some(self.max_level.into())
    }
}

/// tracing のイベントからログ本文だけを取り出す Visitor
#[derive(Default)]
struct MessageVisitor {
    /// `message` フィールドの値
    message: String,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            // `tracing::info!("...")` の message は `fmt::Arguments` として記録される。
            // `Arguments` の Debug は本文をそのまま返すため、引用符は付かない
            self.message = format!("{value:?}");
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        }
    }
}

/// `rtc_log_format_file` と同じ `crate::file.rs` 形式へ整える
fn format_file(target: &str, file: &str) -> String {
    let crate_name = target.split("::").next().unwrap_or(target);
    let file_name = std::path::Path::new(file)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(file);
    format!("{crate_name}::{file_name}")
}

/// tracing のレベルを libwebrtc の `Severity` へ変換する
fn severity_for(level: Level) -> Severity {
    match level {
        Level::ERROR => Severity::Error,
        Level::WARN => Severity::Warning,
        Level::INFO => Severity::Info,
        Level::DEBUG | Level::TRACE => Severity::Verbose,
    }
}

/// `--log-level` の値を転送する最大レベルへ変換する
///
/// `Severity::None` は `None` を返し、すべてのイベントを抑制する。
pub(crate) fn max_level_for(severity: Severity) -> Option<Level> {
    match severity {
        Severity::Verbose => Some(Level::DEBUG),
        Severity::Info => Some(Level::INFO),
        Severity::Warning => Some(Level::WARN),
        Severity::Error => Some(Level::ERROR),
        Severity::None => None,
        // CLI からは Raw を設定しない
        Severity::Raw(_) => Some(Level::INFO),
    }
}

/// `tracing` の出力先を libwebrtc のログ出力にする
///
/// プロセスで 1 回だけ呼ぶ。2 回目以降は無視される
/// (`set_global_default` が失敗する)。
pub(crate) fn install(max_level: Option<Level>) {
    let subscriber = tracing_subscriber::registry().with(WebRtcLayer { max_level });
    let _ = tracing::subscriber::set_global_default(subscriber);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--log-level` の値が同じ意味の tracing レベルへ対応すること
    #[test]
    fn max_level_matches_severity() {
        assert_eq!(max_level_for(Severity::Verbose), Some(Level::DEBUG));
        assert_eq!(max_level_for(Severity::Info), Some(Level::INFO));
        assert_eq!(max_level_for(Severity::Warning), Some(Level::WARN));
        assert_eq!(max_level_for(Severity::Error), Some(Level::ERROR));
        assert_eq!(max_level_for(Severity::None), None);
    }

    /// ログのファイル表示が `crate::file.rs` 形式になること
    #[test]
    fn format_file_matches_rtc_log_style() {
        assert_eq!(
            format_file("zakuro_core::stats", "zakuro-core/src/stats.rs"),
            "zakuro_core::stats.rs"
        );
        assert_eq!(
            format_file("zakuro::main", "zakuro/src/main.rs"),
            "zakuro::main.rs"
        );
        // パスが無い場合もそのまま使う
        assert_eq!(format_file("a::b", "b.rs"), "a::b.rs");
    }

    /// tracing のレベルが libwebrtc の Severity へ対応すること
    #[test]
    fn severity_matches_levels() {
        assert_eq!(severity_for(Level::ERROR), Severity::Error);
        assert_eq!(severity_for(Level::WARN), Severity::Warning);
        assert_eq!(severity_for(Level::INFO), Severity::Info);
        assert_eq!(severity_for(Level::DEBUG), Severity::Verbose);
        assert_eq!(severity_for(Level::TRACE), Severity::Verbose);
    }
}
