//! zakuro の負荷試験ツールで共有する基盤
//!
//! Sora (WebRTC) 版と MOQ 版のバイナリで共有する、libwebrtc に依存しない処理を置く。
//! ログは `tracing` を使い、出力先と形式は各バイナリが決める
//! (Sora 版は libwebrtc のログ出力へ転送する Layer、MOQ 版は tracing-subscriber)。

pub mod http_server;
pub mod json_rpc;
pub mod stats;
