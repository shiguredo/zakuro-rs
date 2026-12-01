//! ake のテーブルの Parquet スキーマ定義
//!
//! C++ 版 zakuro の DDL と同じ列構成を持つ。ただし Parquet では
//! 以下の点が異なる:
//!
//! - `pk` 列とシーケンス、インデックスは持たない。行の順序はファイル内で保持され、
//!   集計時に行番号 (`ROW_NUMBER()`) で代替できる
//! - `zakuro` テーブルは追記専用のため `kind` 列を持ち、起動時に `start`、
//!   正常終了時に `stop` の行を書く (C++ 版の DDL は `stop_timestamp` を UPDATE する)
//! - `zakuro` テーブルのライブラリのバージョン列のうち ake にはバージョン取得 API が
//!   ないため、その列は持たない
//! - `zakuro_scenario` の `sora_signaling_urls` は配列型がないため、VARIANT 列に
//!   JSON 配列として入れる (C++ 版の DDL では配列列)
//! - `config_json` は JSON で表現できない型 (配列など) を含むため VARIANT 列に入れる
//!   (C++ 版の DDL では `JSON` 型)
//! - `data_channel_identifier` は SMALLINT の代わりに INT32 を使う (ake に 16 bit 整数がない)
//!
//! 列の順序は rows.rs のバッチ変換関数と一致させること。

use ake::error::Error as AkeError;
use ake::parquet::error::Error as ParquetError;
use ake::parquet::schema::{DataType, Field, Schema};

/// Parquet のエラーを ake のエラーへ包む
fn parquet(error: ParquetError) -> AkeError {
    AkeError::Parquet { error }
}

/// NULL を許容しないカラム定義を作る
fn field(name: &str, data_type: DataType) -> Field {
    Field::new(name, data_type)
}

/// NULL を許容するカラム定義を作る
fn optional(name: &str, data_type: DataType) -> Field {
    Field::nullable(name, data_type)
}

/// `rtc_stats_*` テーブルに共通する列 (DuckDB 版の `pk` を除く)
///
/// 列の順序は rows.rs のバッチ変換と一致させること。
fn common_fields() -> Vec<Field> {
    vec![
        field("instance_id", DataType::Int32),
        field("timestamp", DataType::Timestamp),
        field("channel_id", DataType::String),
        field("session_id", DataType::String),
        field("connection_id", DataType::String),
        optional("rtc_timestamp", DataType::Float64),
        field("type", DataType::String),
        field("id", DataType::String),
    ]
}

/// 共通列に続けて、テーブル固有の列を追加してスキーマを作る
fn schema_with_common(extra: Vec<Field>) -> Result<Schema, AkeError> {
    let mut fields = common_fields();
    fields.extend(extra);
    Schema::new(fields).map_err(parquet)
}

/// `zakuro`: 起動情報 (start 行と stop 行で 2 行)
fn zakuro_schema() -> Result<Schema, AkeError> {
    Schema::new(vec![
        field("kind", DataType::String),
        optional("version", DataType::String),
        optional("sora_sdk_version", DataType::String),
        optional("webrtc_version", DataType::String),
        optional("openh264_version", DataType::String),
        optional("environment", DataType::String),
        optional("config_mode", DataType::String),
        optional("config_json", DataType::Variant),
        field("timestamp", DataType::Timestamp),
    ])
    .map_err(parquet)
}

/// `zakuro_scenario`: 各インスタンスのシナリオ設定
fn scenario_schema() -> Result<Schema, AkeError> {
    Schema::new(vec![
        field("instance_id", DataType::Int32),
        field("vcs", DataType::Int64),
        optional("duration", DataType::Float64),
        optional("repeat_interval", DataType::Float64),
        field("max_retry", DataType::Int64),
        field("retry_interval", DataType::Float64),
        field("sora_signaling_urls", DataType::Variant),
        field("sora_channel_id", DataType::String),
        field("sora_role", DataType::String),
    ])
    .map_err(parquet)
}

/// `connection`: 接続情報 (各 Sora connection 1 行)
fn connection_schema() -> Result<Schema, AkeError> {
    Schema::new(vec![
        field("instance_id", DataType::Int32),
        field("vc_id", DataType::Int32),
        field("timestamp", DataType::Timestamp),
        field("channel_id", DataType::String),
        field("connection_id", DataType::String),
        field("session_id", DataType::String),
        field("role", DataType::String),
        field("audio", DataType::Boolean),
        field("video", DataType::Boolean),
        field("websocket_connected", DataType::Boolean),
        field("datachannel_connected", DataType::Boolean),
    ])
    .map_err(parquet)
}

/// `connection_lifecycle`: 接続 1 本のライフサイクル (接続終了時に 1 行)
fn lifecycle_schema() -> Result<Schema, AkeError> {
    Schema::new(vec![
        field("instance_id", DataType::Int32),
        field("vc_id", DataType::Int32),
        field("channel_id", DataType::String),
        field("role", DataType::String),
        optional("connection_id", DataType::String),
        optional("session_id", DataType::String),
        field("attempt_started_at", DataType::Timestamp),
        optional("offer_received_at", DataType::Timestamp),
        optional("webrtc_connected_at", DataType::Timestamp),
        optional("ice_connected_at", DataType::Timestamp),
        optional("ice_gathering_complete_at", DataType::Timestamp),
        optional("first_video_sent_at", DataType::Timestamp),
        optional("first_video_received_at", DataType::Timestamp),
        optional("first_audio_sent_at", DataType::Timestamp),
        optional("first_audio_received_at", DataType::Timestamp),
        optional("first_delivery_report_at", DataType::Timestamp),
        field("samples", DataType::Int32),
        optional("last_media_activity_at", DataType::Timestamp),
        field("max_idle_samples", DataType::Int32),
        field("disconnected_at", DataType::Timestamp),
        optional("peer_connection_state", DataType::String),
        optional("ice_connection_state", DataType::String),
        optional("ice_gathering_state", DataType::String),
        optional("signaling_state", DataType::String),
        field("end_reason", DataType::String),
        field("outcome", DataType::String),
        optional("failure_reason", DataType::String),
        field("stalled", DataType::Boolean),
    ])
    .map_err(parquet)
}

/// `rtc_stats_codec`: codec 統計 (接続ごとに 1 回)
fn codec_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("mime_type", DataType::String),
        optional("payload_type", DataType::Int64),
        optional("clock_rate", DataType::Int64),
        optional("channels", DataType::Int64),
        optional("sdp_fmtp_line", DataType::String),
        optional("transport_id", DataType::String),
    ])
}

/// `rtc_stats_inbound_rtp`: 受信 RTP ストリーム統計
fn inbound_rtp_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("ssrc", DataType::Int64),
        optional("kind", DataType::String),
        optional("transport_id", DataType::String),
        optional("codec_id", DataType::String),
        optional("packets_received", DataType::Int64),
        optional("packets_lost", DataType::Int64),
        optional("bytes_received", DataType::Int64),
        optional("jitter", DataType::Float64),
        optional("packets_received_with_ect1", DataType::Int64),
        optional("packets_received_with_ce", DataType::Int64),
        optional("packets_reported_as_lost", DataType::Int64),
        optional("packets_reported_as_lost_but_recovered", DataType::Int64),
        optional("last_packet_received_timestamp", DataType::Float64),
        optional("header_bytes_received", DataType::Int64),
        optional("packets_discarded", DataType::Int64),
        optional("fec_bytes_received", DataType::Int64),
        optional("fec_packets_received", DataType::Int64),
        optional("fec_packets_discarded", DataType::Int64),
        optional("nack_count", DataType::Int64),
        optional("pli_count", DataType::Int64),
        optional("fir_count", DataType::Int64),
        optional("track_identifier", DataType::String),
        optional("mid", DataType::String),
        optional("remote_id", DataType::String),
        optional("frames_decoded", DataType::Int64),
        optional("key_frames_decoded", DataType::Int64),
        optional("frames_rendered", DataType::Int64),
        optional("frames_dropped", DataType::Int64),
        optional("frame_width", DataType::Int64),
        optional("frame_height", DataType::Int64),
        optional("frames_per_second", DataType::Float64),
        optional("qp_sum", DataType::Int64),
        optional("total_decode_time", DataType::Float64),
        optional("total_inter_frame_delay", DataType::Float64),
        optional("total_squared_inter_frame_delay", DataType::Float64),
        optional("pause_count", DataType::Int64),
        optional("total_pauses_duration", DataType::Float64),
        optional("freeze_count", DataType::Int64),
        optional("total_freezes_duration", DataType::Float64),
        optional("total_processing_delay", DataType::Float64),
        optional("estimated_playout_timestamp", DataType::Float64),
        optional("jitter_buffer_delay", DataType::Float64),
        optional("jitter_buffer_target_delay", DataType::Float64),
        optional("jitter_buffer_emitted_count", DataType::Int64),
        optional("jitter_buffer_minimum_delay", DataType::Float64),
        optional("total_samples_received", DataType::Int64),
        optional("concealed_samples", DataType::Int64),
        optional("silent_concealed_samples", DataType::Int64),
        optional("concealment_events", DataType::Int64),
        optional("inserted_samples_for_deceleration", DataType::Int64),
        optional("removed_samples_for_acceleration", DataType::Int64),
        optional("audio_level", DataType::Float64),
        optional("total_audio_energy", DataType::Float64),
        optional("total_samples_duration", DataType::Float64),
        optional("frames_received", DataType::Int64),
        optional("decoder_implementation", DataType::String),
        optional("playout_id", DataType::String),
        optional("power_efficient_decoder", DataType::Boolean),
        optional("frames_assembled_from_multiple_packets", DataType::Int64),
        optional("total_assembly_time", DataType::Float64),
        optional("retransmitted_packets_received", DataType::Int64),
        optional("retransmitted_bytes_received", DataType::Int64),
        optional("rtx_ssrc", DataType::Int64),
        optional("fec_ssrc", DataType::Int64),
        optional("total_corruption_probability", DataType::Float64),
        optional("total_squared_corruption_probability", DataType::Float64),
        optional("corruption_measurements", DataType::Int64),
    ])
}

/// `rtc_stats_outbound_rtp`: 送信 RTP ストリーム統計
/// (`psnrSum` / `psnrMeasurements` は record 型のため未対応)
fn outbound_rtp_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("ssrc", DataType::Int64),
        optional("kind", DataType::String),
        optional("transport_id", DataType::String),
        optional("codec_id", DataType::String),
        optional("packets_sent", DataType::Int64),
        optional("bytes_sent", DataType::Int64),
        optional("packets_sent_with_ect1", DataType::Int64),
        optional("mid", DataType::String),
        optional("media_source_id", DataType::String),
        optional("remote_id", DataType::String),
        optional("rid", DataType::String),
        optional("encoding_index", DataType::Int64),
        optional("header_bytes_sent", DataType::Int64),
        optional("retransmitted_packets_sent", DataType::Int64),
        optional("retransmitted_bytes_sent", DataType::Int64),
        optional("rtx_ssrc", DataType::Int64),
        optional("target_bitrate", DataType::Float64),
        optional("total_encoded_bytes_target", DataType::Int64),
        optional("frame_width", DataType::Int64),
        optional("frame_height", DataType::Int64),
        optional("frames_per_second", DataType::Float64),
        optional("frames_sent", DataType::Int64),
        optional("huge_frames_sent", DataType::Int64),
        optional("frames_encoded", DataType::Int64),
        optional("key_frames_encoded", DataType::Int64),
        optional("qp_sum", DataType::Int64),
        optional("total_encode_time", DataType::Float64),
        optional("total_packet_send_delay", DataType::Float64),
        optional("quality_limitation_reason", DataType::String),
        optional("quality_limitation_duration_none", DataType::Float64),
        optional("quality_limitation_duration_cpu", DataType::Float64),
        optional("quality_limitation_duration_bandwidth", DataType::Float64),
        optional("quality_limitation_duration_other", DataType::Float64),
        optional("quality_limitation_resolution_changes", DataType::Int64),
        optional("nack_count", DataType::Int64),
        optional("pli_count", DataType::Int64),
        optional("fir_count", DataType::Int64),
        optional("encoder_implementation", DataType::String),
        optional("power_efficient_encoder", DataType::Boolean),
        optional("active", DataType::Boolean),
        optional("scalability_mode", DataType::String),
    ])
}

/// `rtc_stats_media_source`: メディアソース統計
fn media_source_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("track_identifier", DataType::String),
        optional("kind", DataType::String),
        optional("audio_level", DataType::Float64),
        optional("total_audio_energy", DataType::Float64),
        optional("total_samples_duration", DataType::Float64),
        optional("echo_return_loss", DataType::Float64),
        optional("echo_return_loss_enhancement", DataType::Float64),
        optional("width", DataType::Int64),
        optional("height", DataType::Int64),
        optional("frames", DataType::Int64),
        optional("frames_per_second", DataType::Float64),
    ])
}

/// `rtc_stats_remote_inbound_rtp`: リモート受信 RTP 統計
fn remote_inbound_rtp_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("ssrc", DataType::Int64),
        optional("kind", DataType::String),
        optional("transport_id", DataType::String),
        optional("codec_id", DataType::String),
        optional("packets_received", DataType::Int64),
        optional("packets_received_with_ect1", DataType::Int64),
        optional("packets_received_with_ce", DataType::Int64),
        optional("packets_reported_as_lost", DataType::Int64),
        optional("packets_reported_as_lost_but_recovered", DataType::Int64),
        optional("packets_lost", DataType::Int64),
        optional("jitter", DataType::Float64),
        optional("local_id", DataType::String),
        optional("round_trip_time", DataType::Float64),
        optional("total_round_trip_time", DataType::Float64),
        optional("fraction_lost", DataType::Float64),
        optional("round_trip_time_measurements", DataType::Int64),
        optional("packets_with_bleached_ect1_marking", DataType::Int64),
    ])
}

/// `rtc_stats_remote_outbound_rtp`: リモート送信 RTP 統計
fn remote_outbound_rtp_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("ssrc", DataType::Int64),
        optional("kind", DataType::String),
        optional("transport_id", DataType::String),
        optional("codec_id", DataType::String),
        optional("packets_sent", DataType::Int64),
        optional("bytes_sent", DataType::Int64),
        optional("local_id", DataType::String),
        optional("remote_timestamp", DataType::Float64),
        optional("reports_sent", DataType::Int64),
        optional("round_trip_time", DataType::Float64),
        optional("total_round_trip_time", DataType::Float64),
        optional("round_trip_time_measurements", DataType::Int64),
    ])
}

/// `rtc_stats_data_channel`: データチャネル統計
fn data_channel_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("label", DataType::String),
        optional("protocol", DataType::String),
        optional("data_channel_identifier", DataType::Int32),
        optional("state", DataType::String),
        optional("messages_sent", DataType::Int64),
        optional("bytes_sent", DataType::Int64),
        optional("messages_received", DataType::Int64),
        optional("bytes_received", DataType::Int64),
    ])
}

/// `rtc_stats_transport`: トランスポート統計
fn transport_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("packets_sent", DataType::Int64),
        optional("packets_received", DataType::Int64),
        optional("bytes_sent", DataType::Int64),
        optional("bytes_received", DataType::Int64),
        optional("ice_role", DataType::String),
        optional("ice_state", DataType::String),
        optional("dtls_state", DataType::String),
        optional("dtls_role", DataType::String),
        optional("selected_candidate_pair_id", DataType::String),
        optional("selected_candidate_pair_changes", DataType::Int64),
        optional("local_certificate_id", DataType::String),
        optional("remote_certificate_id", DataType::String),
        optional("tls_version", DataType::String),
        optional("dtls_cipher", DataType::String),
        optional("srtp_cipher", DataType::String),
    ])
}

/// `rtc_stats_candidate_pair`: ICE candidate pair 統計
fn candidate_pair_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("transport_id", DataType::String),
        optional("local_candidate_id", DataType::String),
        optional("remote_candidate_id", DataType::String),
        optional("state", DataType::String),
        optional("nominated", DataType::Boolean),
        optional("packets_sent", DataType::Int64),
        optional("packets_received", DataType::Int64),
        optional("bytes_sent", DataType::Int64),
        optional("bytes_received", DataType::Int64),
        optional("current_round_trip_time", DataType::Float64),
        optional("total_round_trip_time", DataType::Float64),
        optional("available_outgoing_bitrate", DataType::Float64),
        optional("available_incoming_bitrate", DataType::Float64),
        optional("requests_sent", DataType::Int64),
        optional("requests_received", DataType::Int64),
        optional("responses_sent", DataType::Int64),
        optional("responses_received", DataType::Int64),
        optional("consent_requests_sent", DataType::Int64),
        optional("packets_discarded_on_send", DataType::Int64),
        optional("bytes_discarded_on_send", DataType::Int64),
    ])
}

/// `rtc_stats_local_candidate`: ローカル ICE 候補 (接続ごとに 1 回)
fn local_candidate_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("transport_id", DataType::String),
        optional("address", DataType::String),
        optional("port", DataType::Int32),
        optional("protocol", DataType::String),
        optional("candidate_type", DataType::String),
        optional("relay_protocol", DataType::String),
        optional("url", DataType::String),
        optional("network_type", DataType::String),
        optional("priority", DataType::Int64),
        optional("foundation", DataType::String),
        optional("tcp_type", DataType::String),
    ])
}

/// `rtc_stats_remote_candidate`: リモート ICE 候補 (接続ごとに 1 回)
fn remote_candidate_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("transport_id", DataType::String),
        optional("address", DataType::String),
        optional("port", DataType::Int32),
        optional("protocol", DataType::String),
        optional("candidate_type", DataType::String),
        optional("priority", DataType::Int64),
        optional("foundation", DataType::String),
        optional("tcp_type", DataType::String),
    ])
}

/// `rtc_stats_peer_connection`: PeerConnection 統計
fn peer_connection_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("data_channels_opened", DataType::Int64),
        optional("data_channels_closed", DataType::Int64),
    ])
}

/// `rtc_stats_media_playout`: 音声再生統計
fn media_playout_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("kind", DataType::String),
        optional("synthesized_samples_duration", DataType::Float64),
        optional("synthesized_samples_events", DataType::Int64),
        optional("total_samples_duration", DataType::Float64),
        optional("total_playout_delay", DataType::Float64),
        optional("total_samples_count", DataType::Int64),
    ])
}

/// `rtc_stats_certificate`: DTLS 証明書の識別子 (接続ごとに 1 回)
fn certificate_schema() -> Result<Schema, AkeError> {
    schema_with_common(vec![
        optional("fingerprint", DataType::String),
        optional("fingerprint_algorithm", DataType::String),
        optional("issuer_certificate_id", DataType::String),
    ])
}

/// テーブル名とスキーマの組み合わせ
///
/// ake の `create_table` に渡す順序 (= TableId の値) を決める。
pub(crate) struct TableSpec {
    pub(crate) name: &'static str,
    pub(crate) schema: Schema,
}

/// すべてのテーブルのスキーマを作る
///
/// 返す並び順が ake の TableId の値になる。この順序は rows.rs のバッチ変換と
/// writer.rs の append 順序と一致させること。
pub(crate) fn table_specs() -> Result<Vec<TableSpec>, AkeError> {
    Ok(vec![
        TableSpec {
            name: "zakuro",
            schema: zakuro_schema()?,
        },
        TableSpec {
            name: "zakuro_scenario",
            schema: scenario_schema()?,
        },
        TableSpec {
            name: "connection",
            schema: connection_schema()?,
        },
        TableSpec {
            name: "connection_lifecycle",
            schema: lifecycle_schema()?,
        },
        TableSpec {
            name: "rtc_stats_codec",
            schema: codec_schema()?,
        },
        TableSpec {
            name: "rtc_stats_inbound_rtp",
            schema: inbound_rtp_schema()?,
        },
        TableSpec {
            name: "rtc_stats_outbound_rtp",
            schema: outbound_rtp_schema()?,
        },
        TableSpec {
            name: "rtc_stats_media_source",
            schema: media_source_schema()?,
        },
        TableSpec {
            name: "rtc_stats_remote_inbound_rtp",
            schema: remote_inbound_rtp_schema()?,
        },
        TableSpec {
            name: "rtc_stats_remote_outbound_rtp",
            schema: remote_outbound_rtp_schema()?,
        },
        TableSpec {
            name: "rtc_stats_data_channel",
            schema: data_channel_schema()?,
        },
        TableSpec {
            name: "rtc_stats_transport",
            schema: transport_schema()?,
        },
        TableSpec {
            name: "rtc_stats_candidate_pair",
            schema: candidate_pair_schema()?,
        },
        TableSpec {
            name: "rtc_stats_local_candidate",
            schema: local_candidate_schema()?,
        },
        TableSpec {
            name: "rtc_stats_remote_candidate",
            schema: remote_candidate_schema()?,
        },
        TableSpec {
            name: "rtc_stats_peer_connection",
            schema: peer_connection_schema()?,
        },
        TableSpec {
            name: "rtc_stats_media_playout",
            schema: media_playout_schema()?,
        },
        TableSpec {
            name: "rtc_stats_certificate",
            schema: certificate_schema()?,
        },
    ])
}

/// テーブル名の一覧 (`table_specs` と同じ順序)
///
/// main 側が、同じセッション名のセグメントが既に無いことを確認するために使う。
pub(crate) fn table_names() -> Vec<&'static str> {
    table_specs()
        .expect("never fails: the built-in schemas are valid")
        .into_iter()
        .map(|spec| spec.name)
        .collect()
}
