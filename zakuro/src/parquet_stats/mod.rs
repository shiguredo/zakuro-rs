//! Parquet ストア (ake) への統計情報書き込み
//!
//! 1 プロセスにつき 1 つのセッション (起動時刻を名前に持つディレクトリ) を生成し、
//! Zakuro の起動情報・シナリオ設定・接続情報・WebRTC RTCStats を定期的に
//! Parquet ファイル (ake のセグメント) として保存する。
//!
//! ストアの配置は `--parquet-output-dir` 直下であり、セグメントは
//! `tables/<テーブル名>/<セッション名>/000000.parquet` の形で公開される。
//! 複数回起動した試験のセグメントは、セッションごとに分かれて同じストアに集まる。
//!
//! 書き込みは VirtualClient (= 1 Sora connection) ごとに
//! `sora_sdk::SoraConnectionHandle::get_stats()` を `--parquet-interval` 秒間隔で呼び、
//! 戻り JSON の `type` で振り分けて対応テーブルに入れる。
//!
//! 制御コマンド (起動情報、接続行、ライフサイクル、codec) は unbounded チャネルで欠落させない。
//! 統計サンプルは接続 1 本 × 1 tick を 1 メッセージにし、writer がテーブルごとの
//! バッチにして ake エンジンへ追加する。同じ接続の未書き込みサンプルは最新だけを残す。
//!
//! ake は Sans I/O のため、エンジンが依頼するファイル I/O を writer の
//! `spawn_blocking` スレッド内で実行する (`runner.rs`)。
//! エンジン自体は 1 スレッドだけで動かす (ake は同時に 1 エンジンまでの前提)。

pub(crate) mod module;
pub(crate) mod rows;
pub(crate) mod runner;
pub(crate) mod schema;
pub(crate) mod stats_json;
pub(crate) mod writer;

pub(crate) use rows::{
    ConnectionIds, InsertConnectionLifecycleRow, InsertConnectionRow, InsertZakuroRow,
    InsertZakuroScenarioRow, WriteCommand,
};
pub(crate) use stats_json::{
    CandidateIdentity, CodecIdentity, build_config_json, generate_session_name, parse_offer_ids,
    parse_rtc_stats,
};
pub(crate) use writer::{ParquetClient, ParquetStatsWriter, ParquetWriterConfig};
