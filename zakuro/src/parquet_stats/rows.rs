// ============================================================================
// Row 構造体
// ============================================================================

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ake::error::Error as AkeError;
use ake::parquet::column::{Column, ColumnBatch, VariantValue};
use ake::parquet::error::Error as ParquetError;
use ake::parquet::variant::{self, Variant};

/// parquet::error::Error を ake::error::Error へ包む
fn parquet(error: ParquetError) -> AkeError {
    AkeError::Parquet { error }
}

/// `type:offer` メッセージから抽出した接続識別子
#[derive(Debug, Clone)]
pub(crate) struct ConnectionIds {
    pub(crate) connection_id: String,
    pub(crate) session_id: String,
}

/// writer の制御チャネルへ送るコマンド
///
/// 件数は接続数に比例し、試験時間には比例しない。統計サンプルとは別チャネルで、
/// 満杯による欠落を起こさない。
///
/// すべての variant が行の追加を表すため、`Insert` 接頭辞で統一している
/// (clippy::enum_variant_names の指摘は意図的な命名で受ける)。
#[expect(clippy::enum_variant_names)]
pub(crate) enum WriteCommand {
    InsertZakuro(Box<InsertZakuroRow>),
    InsertZakuroStop { stop_timestamp: SystemTime },
    InsertZakuroScenario(Box<InsertZakuroScenarioRow>),
    InsertConnection(Box<InsertConnectionRow>),
    InsertConnectionLifecycle(Box<InsertConnectionLifecycleRow>),
    InsertRtcStatsCodec(Box<RtcStatsCodecRow>),
    InsertRtcStatsLocalCandidate(Box<RtcStatsLocalCandidateRow>),
    InsertRtcStatsRemoteCandidate(Box<RtcStatsRemoteCandidateRow>),
    InsertRtcStatsCertificate(Box<RtcStatsCertificateRow>),
}

/// 接続 1 本の 1 回の `get_stats` から切り出した RTC 統計行
///
/// codec と ICE 候補そのものは含まない。それらは内容が変わらないため、
/// 接続ごとに 1 回だけ制御チャネルへ送る。
pub(crate) struct StatsSample {
    pub(crate) instance_id: u32,
    pub(crate) vc_id: u32,
    pub(crate) inbound: Vec<RtcStatsInboundRtpRow>,
    pub(crate) outbound: Vec<RtcStatsOutboundRtpRow>,
    pub(crate) media_source: Vec<RtcStatsMediaSourceRow>,
    pub(crate) remote_inbound: Vec<RtcStatsRemoteInboundRtpRow>,
    pub(crate) remote_outbound: Vec<RtcStatsRemoteOutboundRtpRow>,
    pub(crate) data_channel: Vec<RtcStatsDataChannelRow>,
    pub(crate) transport: Vec<RtcStatsTransportRow>,
    pub(crate) candidate_pair: Vec<RtcStatsCandidatePairRow>,
    pub(crate) peer_connection: Vec<RtcStatsPeerConnectionRow>,
    pub(crate) media_playout: Vec<RtcStatsMediaPlayoutRow>,
}

impl StatsSample {
    /// 行を持たないサンプルを作る
    pub(crate) fn empty(instance_id: u32, vc_id: u32) -> Self {
        Self {
            instance_id,
            vc_id,
            inbound: Vec::new(),
            outbound: Vec::new(),
            media_source: Vec::new(),
            remote_inbound: Vec::new(),
            remote_outbound: Vec::new(),
            data_channel: Vec::new(),
            transport: Vec::new(),
            candidate_pair: Vec::new(),
            peer_connection: Vec::new(),
            media_playout: Vec::new(),
        }
    }

    /// テーブルへ書く行が 1 つでもあるか
    pub(crate) fn has_rows(&self) -> bool {
        self.row_count() > 0
    }

    /// このサンプルに含まれる統計行数
    pub(crate) fn row_count(&self) -> usize {
        self.inbound.len()
            + self.outbound.len()
            + self.media_source.len()
            + self.remote_inbound.len()
            + self.remote_outbound.len()
            + self.data_channel.len()
            + self.transport.len()
            + self.candidate_pair.len()
            + self.peer_connection.len()
            + self.media_playout.len()
    }
}

/// `zakuro` テーブルへの 1 行
///
/// 追記専用のため UPDATE が使えない。起動時に `kind = "start"` の行を書き、
/// 正常終了時に `kind = "stop"` の行を書く。panic / SIGKILL では stop 行が残らない。
#[derive(Clone)]
pub(crate) struct InsertZakuroRow {
    /// 行の種別 (`start` / `stop`)
    pub(crate) kind: &'static str,
    /// 起動情報 (stop 行では None)
    pub(crate) version: Option<String>,
    pub(crate) sora_sdk_version: Option<String>,
    pub(crate) webrtc_version: Option<String>,
    pub(crate) openh264_version: Option<String>,
    /// 環境情報 (stop 行では None)
    pub(crate) environment: Option<String>,
    /// 設定モード (`ARGS` / `JSONC`)。stop 行では None
    pub(crate) config_mode: Option<String>,
    /// 起動設定の JSON (VARIANT 列へ入れる)。stop 行では None
    pub(crate) config_json: Option<String>,
    /// start 行は起動時刻、stop 行は終了時刻
    pub(crate) timestamp: SystemTime,
}

impl InsertZakuroRow {
    /// 正常終了時に書く stop 行を作る
    ///
    /// 追記専用のため UPDATE が使えない。起動情報の列は stop 行では NULL にする。
    pub(crate) fn stop(stop_timestamp: SystemTime) -> Self {
        Self {
            kind: "stop",
            version: None,
            sora_sdk_version: None,
            webrtc_version: None,
            openh264_version: None,
            environment: None,
            config_mode: None,
            config_json: None,
            timestamp: stop_timestamp,
        }
    }
}

/// `zakuro_scenario` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct InsertZakuroScenarioRow {
    pub(crate) instance_id: u32,
    pub(crate) vcs: u32,
    pub(crate) duration: Option<f64>,
    pub(crate) repeat_interval: Option<f64>,
    pub(crate) max_retry: u32,
    pub(crate) retry_interval: f64,
    pub(crate) sora_signaling_urls: Vec<String>,
    pub(crate) sora_channel_id: String,
    pub(crate) sora_role: String,
}

/// `connection` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct InsertConnectionRow {
    pub(crate) instance_id: u32,
    pub(crate) vc_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) connection_id: String,
    pub(crate) session_id: String,
    pub(crate) role: String,
    pub(crate) audio: bool,
    pub(crate) video: bool,
}

/// `connection_lifecycle` テーブルへの 1 行
///
/// 接続 1 本につき 1 行を、接続が終了した時点で書く。接続の構築に失敗した場合は
/// connection_id / session_id が無いまま 1 行を書く (試行そのものは記録に残す)。
#[derive(Clone)]
pub(crate) struct InsertConnectionLifecycleRow {
    pub(crate) instance_id: u32,
    pub(crate) vc_id: u32,
    pub(crate) channel_id: String,
    pub(crate) role: String,
    pub(crate) connection_id: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) attempt_started_at: SystemTime,
    pub(crate) offer_received_at: Option<SystemTime>,
    pub(crate) webrtc_connected_at: Option<SystemTime>,
    pub(crate) ice_connected_at: Option<SystemTime>,
    pub(crate) ice_gathering_complete_at: Option<SystemTime>,
    pub(crate) first_video_sent_at: Option<SystemTime>,
    pub(crate) first_video_received_at: Option<SystemTime>,
    pub(crate) first_audio_sent_at: Option<SystemTime>,
    pub(crate) first_audio_received_at: Option<SystemTime>,
    pub(crate) first_delivery_report_at: Option<SystemTime>,
    pub(crate) samples: u32,
    pub(crate) last_media_activity_at: Option<SystemTime>,
    pub(crate) max_idle_samples: u32,
    pub(crate) disconnected_at: SystemTime,
    pub(crate) peer_connection_state: Option<&'static str>,
    pub(crate) ice_connection_state: Option<&'static str>,
    pub(crate) ice_gathering_state: Option<&'static str>,
    pub(crate) signaling_state: Option<&'static str>,
    pub(crate) end_reason: &'static str,
    /// 接続の判定結果 (`success` / `failure` / `unjudged`)
    pub(crate) outcome: &'static str,
    /// 失敗理由 (成功と判定不能の場合は NULL)
    pub(crate) failure_reason: Option<&'static str>,
    /// メディアが止まった状態か
    pub(crate) stalled: bool,
}

/// `rtc_stats_codec` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsCodecRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) mime_type: Option<String>,
    pub(crate) payload_type: Option<i64>,
    pub(crate) clock_rate: Option<i64>,
    pub(crate) channels: Option<i64>,
    pub(crate) sdp_fmtp_line: Option<String>,
    pub(crate) transport_id: Option<String>,
}

/// `rtc_stats_inbound_rtp` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsInboundRtpRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) ssrc: Option<i64>,
    pub(crate) kind: Option<String>,
    pub(crate) transport_id: Option<String>,
    pub(crate) codec_id: Option<String>,
    pub(crate) packets_received: Option<i64>,
    pub(crate) packets_lost: Option<i64>,
    pub(crate) bytes_received: Option<i64>,
    pub(crate) jitter: Option<f64>,
    pub(crate) packets_received_with_ect1: Option<i64>,
    pub(crate) packets_received_with_ce: Option<i64>,
    pub(crate) packets_reported_as_lost: Option<i64>,
    pub(crate) packets_reported_as_lost_but_recovered: Option<i64>,
    pub(crate) last_packet_received_timestamp: Option<f64>,
    pub(crate) header_bytes_received: Option<i64>,
    pub(crate) packets_discarded: Option<i64>,
    pub(crate) fec_bytes_received: Option<i64>,
    pub(crate) fec_packets_received: Option<i64>,
    pub(crate) fec_packets_discarded: Option<i64>,
    pub(crate) nack_count: Option<i64>,
    pub(crate) pli_count: Option<i64>,
    pub(crate) fir_count: Option<i64>,
    pub(crate) track_identifier: Option<String>,
    pub(crate) mid: Option<String>,
    pub(crate) remote_id: Option<String>,
    pub(crate) frames_decoded: Option<i64>,
    pub(crate) key_frames_decoded: Option<i64>,
    pub(crate) frames_rendered: Option<i64>,
    pub(crate) frames_dropped: Option<i64>,
    pub(crate) frame_width: Option<i64>,
    pub(crate) frame_height: Option<i64>,
    pub(crate) frames_per_second: Option<f64>,
    pub(crate) qp_sum: Option<i64>,
    pub(crate) total_decode_time: Option<f64>,
    pub(crate) total_inter_frame_delay: Option<f64>,
    pub(crate) total_squared_inter_frame_delay: Option<f64>,
    pub(crate) pause_count: Option<i64>,
    pub(crate) total_pauses_duration: Option<f64>,
    pub(crate) freeze_count: Option<i64>,
    pub(crate) total_freezes_duration: Option<f64>,
    pub(crate) total_processing_delay: Option<f64>,
    pub(crate) estimated_playout_timestamp: Option<f64>,
    pub(crate) jitter_buffer_delay: Option<f64>,
    pub(crate) jitter_buffer_target_delay: Option<f64>,
    pub(crate) jitter_buffer_emitted_count: Option<i64>,
    pub(crate) jitter_buffer_minimum_delay: Option<f64>,
    pub(crate) total_samples_received: Option<i64>,
    pub(crate) concealed_samples: Option<i64>,
    pub(crate) silent_concealed_samples: Option<i64>,
    pub(crate) concealment_events: Option<i64>,
    pub(crate) inserted_samples_for_deceleration: Option<i64>,
    pub(crate) removed_samples_for_acceleration: Option<i64>,
    pub(crate) audio_level: Option<f64>,
    pub(crate) total_audio_energy: Option<f64>,
    pub(crate) total_samples_duration: Option<f64>,
    pub(crate) frames_received: Option<i64>,
    pub(crate) decoder_implementation: Option<String>,
    pub(crate) playout_id: Option<String>,
    pub(crate) power_efficient_decoder: Option<bool>,
    pub(crate) frames_assembled_from_multiple_packets: Option<i64>,
    pub(crate) total_assembly_time: Option<f64>,
    pub(crate) retransmitted_packets_received: Option<i64>,
    pub(crate) retransmitted_bytes_received: Option<i64>,
    pub(crate) rtx_ssrc: Option<i64>,
    pub(crate) fec_ssrc: Option<i64>,
    pub(crate) total_corruption_probability: Option<f64>,
    pub(crate) total_squared_corruption_probability: Option<f64>,
    pub(crate) corruption_measurements: Option<i64>,
}

/// `rtc_stats_outbound_rtp` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsOutboundRtpRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) ssrc: Option<i64>,
    pub(crate) kind: Option<String>,
    pub(crate) transport_id: Option<String>,
    pub(crate) codec_id: Option<String>,
    pub(crate) packets_sent: Option<i64>,
    pub(crate) bytes_sent: Option<i64>,
    pub(crate) packets_sent_with_ect1: Option<i64>,
    pub(crate) mid: Option<String>,
    pub(crate) media_source_id: Option<String>,
    pub(crate) remote_id: Option<String>,
    pub(crate) rid: Option<String>,
    pub(crate) encoding_index: Option<i64>,
    pub(crate) header_bytes_sent: Option<i64>,
    pub(crate) retransmitted_packets_sent: Option<i64>,
    pub(crate) retransmitted_bytes_sent: Option<i64>,
    pub(crate) rtx_ssrc: Option<i64>,
    pub(crate) target_bitrate: Option<f64>,
    pub(crate) total_encoded_bytes_target: Option<i64>,
    pub(crate) frame_width: Option<i64>,
    pub(crate) frame_height: Option<i64>,
    pub(crate) frames_per_second: Option<f64>,
    pub(crate) frames_sent: Option<i64>,
    pub(crate) huge_frames_sent: Option<i64>,
    pub(crate) frames_encoded: Option<i64>,
    pub(crate) key_frames_encoded: Option<i64>,
    pub(crate) qp_sum: Option<i64>,
    pub(crate) total_encode_time: Option<f64>,
    pub(crate) total_packet_send_delay: Option<f64>,
    pub(crate) quality_limitation_reason: Option<String>,
    pub(crate) quality_limitation_duration_none: Option<f64>,
    pub(crate) quality_limitation_duration_cpu: Option<f64>,
    pub(crate) quality_limitation_duration_bandwidth: Option<f64>,
    pub(crate) quality_limitation_duration_other: Option<f64>,
    pub(crate) quality_limitation_resolution_changes: Option<i64>,
    pub(crate) nack_count: Option<i64>,
    pub(crate) pli_count: Option<i64>,
    pub(crate) fir_count: Option<i64>,
    pub(crate) encoder_implementation: Option<String>,
    pub(crate) power_efficient_encoder: Option<bool>,
    pub(crate) active: Option<bool>,
    pub(crate) scalability_mode: Option<String>,
}

/// `rtc_stats_media_source` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsMediaSourceRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) track_identifier: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) audio_level: Option<f64>,
    pub(crate) total_audio_energy: Option<f64>,
    pub(crate) total_samples_duration: Option<f64>,
    pub(crate) echo_return_loss: Option<f64>,
    pub(crate) echo_return_loss_enhancement: Option<f64>,
    pub(crate) width: Option<i64>,
    pub(crate) height: Option<i64>,
    pub(crate) frames: Option<i64>,
    pub(crate) frames_per_second: Option<f64>,
}

/// `rtc_stats_remote_inbound_rtp` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsRemoteInboundRtpRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) ssrc: Option<i64>,
    pub(crate) kind: Option<String>,
    pub(crate) transport_id: Option<String>,
    pub(crate) codec_id: Option<String>,
    pub(crate) packets_received: Option<i64>,
    pub(crate) packets_received_with_ect1: Option<i64>,
    pub(crate) packets_received_with_ce: Option<i64>,
    pub(crate) packets_reported_as_lost: Option<i64>,
    pub(crate) packets_reported_as_lost_but_recovered: Option<i64>,
    pub(crate) packets_lost: Option<i64>,
    pub(crate) jitter: Option<f64>,
    pub(crate) local_id: Option<String>,
    pub(crate) round_trip_time: Option<f64>,
    pub(crate) total_round_trip_time: Option<f64>,
    pub(crate) fraction_lost: Option<f64>,
    pub(crate) round_trip_time_measurements: Option<i64>,
    pub(crate) packets_with_bleached_ect1_marking: Option<i64>,
}

/// `rtc_stats_remote_outbound_rtp` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsRemoteOutboundRtpRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) ssrc: Option<i64>,
    pub(crate) kind: Option<String>,
    pub(crate) transport_id: Option<String>,
    pub(crate) codec_id: Option<String>,
    pub(crate) packets_sent: Option<i64>,
    pub(crate) bytes_sent: Option<i64>,
    pub(crate) local_id: Option<String>,
    pub(crate) remote_timestamp: Option<f64>,
    pub(crate) reports_sent: Option<i64>,
    pub(crate) round_trip_time: Option<f64>,
    pub(crate) total_round_trip_time: Option<f64>,
    pub(crate) round_trip_time_measurements: Option<i64>,
}

/// `rtc_stats_data_channel` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsDataChannelRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) label: Option<String>,
    pub(crate) protocol: Option<String>,
    pub(crate) data_channel_identifier: Option<i16>,
    pub(crate) state: Option<String>,
    pub(crate) messages_sent: Option<i64>,
    pub(crate) bytes_sent: Option<i64>,
    pub(crate) messages_received: Option<i64>,
    pub(crate) bytes_received: Option<i64>,
}

/// `rtc_stats_transport` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsTransportRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) packets_sent: Option<i64>,
    pub(crate) packets_received: Option<i64>,
    pub(crate) bytes_sent: Option<i64>,
    pub(crate) bytes_received: Option<i64>,
    pub(crate) ice_role: Option<String>,
    pub(crate) ice_state: Option<String>,
    pub(crate) dtls_state: Option<String>,
    pub(crate) dtls_role: Option<String>,
    pub(crate) selected_candidate_pair_id: Option<String>,
    pub(crate) selected_candidate_pair_changes: Option<i64>,
    pub(crate) local_certificate_id: Option<String>,
    pub(crate) remote_certificate_id: Option<String>,
    pub(crate) tls_version: Option<String>,
    pub(crate) dtls_cipher: Option<String>,
    pub(crate) srtp_cipher: Option<String>,
}

/// `rtc_stats_candidate_pair` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsCandidatePairRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) transport_id: Option<String>,
    pub(crate) local_candidate_id: Option<String>,
    pub(crate) remote_candidate_id: Option<String>,
    pub(crate) state: Option<String>,
    pub(crate) nominated: Option<bool>,
    pub(crate) packets_sent: Option<i64>,
    pub(crate) packets_received: Option<i64>,
    pub(crate) bytes_sent: Option<i64>,
    pub(crate) bytes_received: Option<i64>,
    pub(crate) current_round_trip_time: Option<f64>,
    pub(crate) total_round_trip_time: Option<f64>,
    pub(crate) available_outgoing_bitrate: Option<f64>,
    pub(crate) available_incoming_bitrate: Option<f64>,
    pub(crate) requests_sent: Option<i64>,
    pub(crate) requests_received: Option<i64>,
    pub(crate) responses_sent: Option<i64>,
    pub(crate) responses_received: Option<i64>,
    pub(crate) consent_requests_sent: Option<i64>,
    pub(crate) packets_discarded_on_send: Option<i64>,
    pub(crate) bytes_discarded_on_send: Option<i64>,
}

/// `rtc_stats_local_candidate` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsLocalCandidateRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) transport_id: Option<String>,
    pub(crate) address: Option<String>,
    pub(crate) port: Option<i64>,
    pub(crate) protocol: Option<String>,
    pub(crate) candidate_type: Option<String>,
    pub(crate) relay_protocol: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) network_type: Option<String>,
    pub(crate) priority: Option<i64>,
    pub(crate) foundation: Option<String>,
    pub(crate) tcp_type: Option<String>,
}

/// `rtc_stats_remote_candidate` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsRemoteCandidateRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) transport_id: Option<String>,
    pub(crate) address: Option<String>,
    pub(crate) port: Option<i64>,
    pub(crate) protocol: Option<String>,
    pub(crate) candidate_type: Option<String>,
    pub(crate) priority: Option<i64>,
    pub(crate) foundation: Option<String>,
    pub(crate) tcp_type: Option<String>,
}

/// `rtc_stats_peer_connection` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsPeerConnectionRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) data_channels_opened: Option<i64>,
    pub(crate) data_channels_closed: Option<i64>,
}

/// `rtc_stats_media_playout` テーブルへの 1 行
#[derive(Clone)]
pub(crate) struct RtcStatsMediaPlayoutRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) kind: Option<String>,
    pub(crate) synthesized_samples_duration: Option<f64>,
    pub(crate) synthesized_samples_events: Option<i64>,
    pub(crate) total_samples_duration: Option<f64>,
    pub(crate) total_playout_delay: Option<f64>,
    pub(crate) total_samples_count: Option<i64>,
}

/// `rtc_stats_certificate` テーブルへの 1 行
///
/// 証明書本体は残さない。fingerprint で DTLS 証明書を識別する。
#[derive(Clone)]
pub(crate) struct RtcStatsCertificateRow {
    pub(crate) instance_id: u32,
    pub(crate) timestamp: SystemTime,
    pub(crate) channel_id: String,
    pub(crate) session_id: String,
    pub(crate) connection_id: String,
    pub(crate) rtc_timestamp: Option<f64>,
    pub(crate) stats_type: String,
    pub(crate) id: String,
    pub(crate) fingerprint: Option<String>,
    pub(crate) fingerprint_algorithm: Option<String>,
    pub(crate) issuer_certificate_id: Option<String>,
}

// ============================================================================
// Parquet バッチ変換
// ============================================================================

/// `SystemTime` を Parquet TIMESTAMP (UTC 1970-01-01 からのマイクロ秒) へ変換する
///
/// epoch 以前の時刻は 0 に丸める。
fn timestamp_micros(ts: SystemTime) -> i64 {
    ts.duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_micros() as i64
}

/// JSON テキストを VARIANT の値へ変換する
///
/// `config_json` は `build_config_json` が nojson で生成する JSON であるため、
/// パースに失敗することはない。失敗した場合はエラーにする (妥協しない)。
fn json_variant(text: &str) -> Result<VariantValue, AkeError> {
    let variant = ake::json::parse(text)?;
    variant::encode(&variant).map_err(parquet)
}

// ---- カラム組み立てヘルパー ----
//
// いずれも行スライスからカラムを作る。NULL を許容するカラムは、NULL の行を
// プレースホルダーの値 (0 / 空文字列 / 空 Variant) で埋め、有効フラグで NULL を表現する。
// NULL の行のプレースホルダーは保存されないため、内容は何でもよい。

/// 全行に値がある Int32 のカラムを作る
fn required_i32<T>(rows: &[T], value: impl Fn(&T) -> i32) -> Column {
    Column::int32(rows.iter().map(value).collect())
}

/// 全行に値がある Int64 のカラムを作る
fn required_i64<T>(rows: &[T], value: impl Fn(&T) -> i64) -> Column {
    Column::int64(rows.iter().map(value).collect())
}

/// 全行に値がある Float64 のカラムを作る
fn required_f64<T>(rows: &[T], value: impl Fn(&T) -> f64) -> Column {
    Column::float64(rows.iter().map(value).collect())
}

/// 全行に値がある文字列のカラムを作る
fn required_string<T>(rows: &[T], value: impl Fn(&T) -> &str) -> Column {
    Column::string(rows.iter().map(|row| value(row).to_string()).collect())
}

/// 全行に値がある真偽値のカラムを作る
fn required_bool<T>(rows: &[T], value: impl Fn(&T) -> bool) -> Column {
    Column::boolean(rows.iter().map(value).collect())
}

/// 全行に値がある TIMESTAMP のカラムを作る
fn required_timestamp<T>(rows: &[T], value: impl Fn(&T) -> SystemTime) -> Column {
    Column::timestamp(
        rows.iter()
            .map(|row| timestamp_micros(value(row)))
            .collect(),
    )
}

/// NULL を許容する Int32 のカラムを作る
fn optional_i32<T>(rows: &[T], value: impl Fn(&T) -> Option<i32>) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(number) => {
                values.push(number);
                validity.push(true);
            }
            None => {
                values.push(0);
                validity.push(false);
            }
        }
    }
    Column::int32(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// NULL を許容する Int64 のカラムを作る
fn optional_i64<T>(rows: &[T], value: impl Fn(&T) -> Option<i64>) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(number) => {
                values.push(number);
                validity.push(true);
            }
            None => {
                values.push(0);
                validity.push(false);
            }
        }
    }
    Column::int64(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// NULL を許容する Float64 のカラムを作る
fn optional_f64<T>(rows: &[T], value: impl Fn(&T) -> Option<f64>) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(number) => {
                values.push(number);
                validity.push(true);
            }
            None => {
                values.push(0.0);
                validity.push(false);
            }
        }
    }
    Column::float64(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// NULL を許容する文字列のカラムを作る
fn optional_string<T>(rows: &[T], value: impl Fn(&T) -> Option<&str>) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(text) => {
                values.push(text.to_string());
                validity.push(true);
            }
            None => {
                values.push(String::new());
                validity.push(false);
            }
        }
    }
    Column::string(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// NULL を許容する真偽値のカラムを作る
fn optional_bool<T>(rows: &[T], value: impl Fn(&T) -> Option<bool>) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(flag) => {
                values.push(flag);
                validity.push(true);
            }
            None => {
                values.push(false);
                validity.push(false);
            }
        }
    }
    Column::boolean(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// NULL を許容する TIMESTAMP のカラムを作る
fn optional_timestamp<T>(
    rows: &[T],
    value: impl Fn(&T) -> Option<SystemTime>,
) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(ts) => {
                values.push(timestamp_micros(ts));
                validity.push(true);
            }
            None => {
                values.push(0);
                validity.push(false);
            }
        }
    }
    Column::timestamp(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// NULL を許容する VARIANT のカラムを、JSON テキストの並びから作る
fn optional_json<T>(rows: &[T], value: impl Fn(&T) -> Option<&str>) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    let mut validity = Vec::with_capacity(rows.len());
    for row in rows {
        match value(row) {
            Some(text) => {
                values.push(json_variant(text)?);
                validity.push(true);
            }
            None => {
                // NULL の行にも要素は必要。この値は有効フラグが false で保存されない
                values.push(VariantValue::from_encoded(Vec::new(), Vec::new()));
                validity.push(false);
            }
        }
    }
    Column::variant(values)
        .with_validity(validity)
        .map_err(parquet)
}

/// 文字列の配列を VARIANT (JSON 配列) のカラムにする (NULL なし)
///
/// `sora_signaling_urls` など、配列型のない列に使う。
fn string_array_variant<T>(
    rows: &[T],
    value: impl Fn(&T) -> &[String],
) -> Result<Column, AkeError> {
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let elements = value(row)
            .iter()
            .map(|text| Variant::String(text.clone()))
            .collect();
        values.push(variant::encode(&Variant::Array(elements)).map_err(parquet)?);
    }
    Ok(Column::variant(values))
}

/// `zakuro` テーブルのバッチを作る (schema.rs の zakuro_schema と列順を一致させる)
pub(crate) fn zakuro_batch(rows: &[InsertZakuroRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_string(rows, |row| row.kind),
        optional_string(rows, |row| row.version.as_deref())?,
        optional_string(rows, |row| row.sora_sdk_version.as_deref())?,
        optional_string(rows, |row| row.webrtc_version.as_deref())?,
        optional_string(rows, |row| row.openh264_version.as_deref())?,
        optional_string(rows, |row| row.environment.as_deref())?,
        optional_string(rows, |row| row.config_mode.as_deref())?,
        optional_json(rows, |row| row.config_json.as_deref())?,
        required_timestamp(rows, |row| row.timestamp),
    ])
    .map_err(parquet)
}

/// `zakuro_scenario` テーブルのバッチを作る
pub(crate) fn scenario_batch(rows: &[InsertZakuroScenarioRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_i64(rows, |row| row.vcs as i64),
        optional_f64(rows, |row| row.duration)?,
        optional_f64(rows, |row| row.repeat_interval)?,
        required_i64(rows, |row| row.max_retry as i64),
        required_f64(rows, |row| row.retry_interval),
        string_array_variant(rows, |row| &row.sora_signaling_urls)?,
        required_string(rows, |row| row.sora_channel_id.as_str()),
        required_string(rows, |row| row.sora_role.as_str()),
    ])
    .map_err(parquet)
}

/// `connection` テーブルのバッチを作る
pub(crate) fn connection_batch(rows: &[InsertConnectionRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_i32(rows, |row| i32::try_from(row.vc_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.role.as_str()),
        required_bool(rows, |row| row.audio),
        required_bool(rows, |row| row.video),
        // offer は WebSocket 経由で届くため必ず true
        required_bool(rows, |_| true),
        // offer 時点では DataChannel SCTP handshake 未完了のため false
        required_bool(rows, |_| false),
    ])
    .map_err(parquet)
}

/// `connection_lifecycle` テーブルのバッチを作る
pub(crate) fn lifecycle_batch(
    rows: &[InsertConnectionLifecycleRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_i32(rows, |row| i32::try_from(row.vc_id).unwrap_or(0)),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.role.as_str()),
        optional_string(rows, |row| row.connection_id.as_deref())?,
        optional_string(rows, |row| row.session_id.as_deref())?,
        required_timestamp(rows, |row| row.attempt_started_at),
        optional_timestamp(rows, |row| row.offer_received_at)?,
        optional_timestamp(rows, |row| row.webrtc_connected_at)?,
        optional_timestamp(rows, |row| row.ice_connected_at)?,
        optional_timestamp(rows, |row| row.ice_gathering_complete_at)?,
        optional_timestamp(rows, |row| row.first_video_sent_at)?,
        optional_timestamp(rows, |row| row.first_video_received_at)?,
        optional_timestamp(rows, |row| row.first_audio_sent_at)?,
        optional_timestamp(rows, |row| row.first_audio_received_at)?,
        optional_timestamp(rows, |row| row.first_delivery_report_at)?,
        required_i32(rows, |row| i32::try_from(row.samples).unwrap_or(i32::MAX)),
        optional_timestamp(rows, |row| row.last_media_activity_at)?,
        required_i32(rows, |row| {
            i32::try_from(row.max_idle_samples).unwrap_or(i32::MAX)
        }),
        required_timestamp(rows, |row| row.disconnected_at),
        optional_string(rows, |row| row.peer_connection_state)?,
        optional_string(rows, |row| row.ice_connection_state)?,
        optional_string(rows, |row| row.ice_gathering_state)?,
        optional_string(rows, |row| row.signaling_state)?,
        required_string(rows, |row| row.end_reason),
        required_string(rows, |row| row.outcome),
        optional_string(rows, |row| row.failure_reason)?,
        required_bool(rows, |row| row.stalled),
    ])
    .map_err(parquet)
}

/// `rtc_stats_codec` テーブルのバッチを作る
pub(crate) fn codec_batch(rows: &[RtcStatsCodecRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.mime_type.as_deref())?,
        optional_i64(rows, |row| row.payload_type)?,
        optional_i64(rows, |row| row.clock_rate)?,
        optional_i64(rows, |row| row.channels)?,
        optional_string(rows, |row| row.sdp_fmtp_line.as_deref())?,
        optional_string(rows, |row| row.transport_id.as_deref())?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_inbound_rtp` テーブルのバッチを作る
pub(crate) fn inbound_rtp_batch(rows: &[RtcStatsInboundRtpRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_i64(rows, |row| row.ssrc)?,
        optional_string(rows, |row| row.kind.as_deref())?,
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.codec_id.as_deref())?,
        optional_i64(rows, |row| row.packets_received)?,
        optional_i64(rows, |row| row.packets_lost)?,
        optional_i64(rows, |row| row.bytes_received)?,
        optional_f64(rows, |row| row.jitter)?,
        optional_i64(rows, |row| row.packets_received_with_ect1)?,
        optional_i64(rows, |row| row.packets_received_with_ce)?,
        optional_i64(rows, |row| row.packets_reported_as_lost)?,
        optional_i64(rows, |row| row.packets_reported_as_lost_but_recovered)?,
        optional_f64(rows, |row| row.last_packet_received_timestamp)?,
        optional_i64(rows, |row| row.header_bytes_received)?,
        optional_i64(rows, |row| row.packets_discarded)?,
        optional_i64(rows, |row| row.fec_bytes_received)?,
        optional_i64(rows, |row| row.fec_packets_received)?,
        optional_i64(rows, |row| row.fec_packets_discarded)?,
        optional_i64(rows, |row| row.nack_count)?,
        optional_i64(rows, |row| row.pli_count)?,
        optional_i64(rows, |row| row.fir_count)?,
        optional_string(rows, |row| row.track_identifier.as_deref())?,
        optional_string(rows, |row| row.mid.as_deref())?,
        optional_string(rows, |row| row.remote_id.as_deref())?,
        optional_i64(rows, |row| row.frames_decoded)?,
        optional_i64(rows, |row| row.key_frames_decoded)?,
        optional_i64(rows, |row| row.frames_rendered)?,
        optional_i64(rows, |row| row.frames_dropped)?,
        optional_i64(rows, |row| row.frame_width)?,
        optional_i64(rows, |row| row.frame_height)?,
        optional_f64(rows, |row| row.frames_per_second)?,
        optional_i64(rows, |row| row.qp_sum)?,
        optional_f64(rows, |row| row.total_decode_time)?,
        optional_f64(rows, |row| row.total_inter_frame_delay)?,
        optional_f64(rows, |row| row.total_squared_inter_frame_delay)?,
        optional_i64(rows, |row| row.pause_count)?,
        optional_f64(rows, |row| row.total_pauses_duration)?,
        optional_i64(rows, |row| row.freeze_count)?,
        optional_f64(rows, |row| row.total_freezes_duration)?,
        optional_f64(rows, |row| row.total_processing_delay)?,
        optional_f64(rows, |row| row.estimated_playout_timestamp)?,
        optional_f64(rows, |row| row.jitter_buffer_delay)?,
        optional_f64(rows, |row| row.jitter_buffer_target_delay)?,
        optional_i64(rows, |row| row.jitter_buffer_emitted_count)?,
        optional_f64(rows, |row| row.jitter_buffer_minimum_delay)?,
        optional_i64(rows, |row| row.total_samples_received)?,
        optional_i64(rows, |row| row.concealed_samples)?,
        optional_i64(rows, |row| row.silent_concealed_samples)?,
        optional_i64(rows, |row| row.concealment_events)?,
        optional_i64(rows, |row| row.inserted_samples_for_deceleration)?,
        optional_i64(rows, |row| row.removed_samples_for_acceleration)?,
        optional_f64(rows, |row| row.audio_level)?,
        optional_f64(rows, |row| row.total_audio_energy)?,
        optional_f64(rows, |row| row.total_samples_duration)?,
        optional_i64(rows, |row| row.frames_received)?,
        optional_string(rows, |row| row.decoder_implementation.as_deref())?,
        optional_string(rows, |row| row.playout_id.as_deref())?,
        optional_bool(rows, |row| row.power_efficient_decoder)?,
        optional_i64(rows, |row| row.frames_assembled_from_multiple_packets)?,
        optional_f64(rows, |row| row.total_assembly_time)?,
        optional_i64(rows, |row| row.retransmitted_packets_received)?,
        optional_i64(rows, |row| row.retransmitted_bytes_received)?,
        optional_i64(rows, |row| row.rtx_ssrc)?,
        optional_i64(rows, |row| row.fec_ssrc)?,
        optional_f64(rows, |row| row.total_corruption_probability)?,
        optional_f64(rows, |row| row.total_squared_corruption_probability)?,
        optional_i64(rows, |row| row.corruption_measurements)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_outbound_rtp` テーブルのバッチを作る
pub(crate) fn outbound_rtp_batch(rows: &[RtcStatsOutboundRtpRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_i64(rows, |row| row.ssrc)?,
        optional_string(rows, |row| row.kind.as_deref())?,
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.codec_id.as_deref())?,
        optional_i64(rows, |row| row.packets_sent)?,
        optional_i64(rows, |row| row.bytes_sent)?,
        optional_i64(rows, |row| row.packets_sent_with_ect1)?,
        optional_string(rows, |row| row.mid.as_deref())?,
        optional_string(rows, |row| row.media_source_id.as_deref())?,
        optional_string(rows, |row| row.remote_id.as_deref())?,
        optional_string(rows, |row| row.rid.as_deref())?,
        optional_i64(rows, |row| row.encoding_index)?,
        optional_i64(rows, |row| row.header_bytes_sent)?,
        optional_i64(rows, |row| row.retransmitted_packets_sent)?,
        optional_i64(rows, |row| row.retransmitted_bytes_sent)?,
        optional_i64(rows, |row| row.rtx_ssrc)?,
        optional_f64(rows, |row| row.target_bitrate)?,
        optional_i64(rows, |row| row.total_encoded_bytes_target)?,
        optional_i64(rows, |row| row.frame_width)?,
        optional_i64(rows, |row| row.frame_height)?,
        optional_f64(rows, |row| row.frames_per_second)?,
        optional_i64(rows, |row| row.frames_sent)?,
        optional_i64(rows, |row| row.huge_frames_sent)?,
        optional_i64(rows, |row| row.frames_encoded)?,
        optional_i64(rows, |row| row.key_frames_encoded)?,
        optional_i64(rows, |row| row.qp_sum)?,
        optional_f64(rows, |row| row.total_encode_time)?,
        optional_f64(rows, |row| row.total_packet_send_delay)?,
        optional_string(rows, |row| row.quality_limitation_reason.as_deref())?,
        optional_f64(rows, |row| row.quality_limitation_duration_none)?,
        optional_f64(rows, |row| row.quality_limitation_duration_cpu)?,
        optional_f64(rows, |row| row.quality_limitation_duration_bandwidth)?,
        optional_f64(rows, |row| row.quality_limitation_duration_other)?,
        optional_i64(rows, |row| row.quality_limitation_resolution_changes)?,
        optional_i64(rows, |row| row.nack_count)?,
        optional_i64(rows, |row| row.pli_count)?,
        optional_i64(rows, |row| row.fir_count)?,
        optional_string(rows, |row| row.encoder_implementation.as_deref())?,
        optional_bool(rows, |row| row.power_efficient_encoder)?,
        optional_bool(rows, |row| row.active)?,
        optional_string(rows, |row| row.scalability_mode.as_deref())?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_media_source` テーブルのバッチを作る
pub(crate) fn media_source_batch(rows: &[RtcStatsMediaSourceRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.track_identifier.as_deref())?,
        optional_string(rows, |row| row.kind.as_deref())?,
        optional_f64(rows, |row| row.audio_level)?,
        optional_f64(rows, |row| row.total_audio_energy)?,
        optional_f64(rows, |row| row.total_samples_duration)?,
        optional_f64(rows, |row| row.echo_return_loss)?,
        optional_f64(rows, |row| row.echo_return_loss_enhancement)?,
        optional_i64(rows, |row| row.width)?,
        optional_i64(rows, |row| row.height)?,
        optional_i64(rows, |row| row.frames)?,
        optional_f64(rows, |row| row.frames_per_second)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_remote_inbound_rtp` テーブルのバッチを作る
pub(crate) fn remote_inbound_rtp_batch(
    rows: &[RtcStatsRemoteInboundRtpRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_i64(rows, |row| row.ssrc)?,
        optional_string(rows, |row| row.kind.as_deref())?,
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.codec_id.as_deref())?,
        optional_i64(rows, |row| row.packets_received)?,
        optional_i64(rows, |row| row.packets_received_with_ect1)?,
        optional_i64(rows, |row| row.packets_received_with_ce)?,
        optional_i64(rows, |row| row.packets_reported_as_lost)?,
        optional_i64(rows, |row| row.packets_reported_as_lost_but_recovered)?,
        optional_i64(rows, |row| row.packets_lost)?,
        optional_f64(rows, |row| row.jitter)?,
        optional_string(rows, |row| row.local_id.as_deref())?,
        optional_f64(rows, |row| row.round_trip_time)?,
        optional_f64(rows, |row| row.total_round_trip_time)?,
        optional_f64(rows, |row| row.fraction_lost)?,
        optional_i64(rows, |row| row.round_trip_time_measurements)?,
        optional_i64(rows, |row| row.packets_with_bleached_ect1_marking)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_remote_outbound_rtp` テーブルのバッチを作る
pub(crate) fn remote_outbound_rtp_batch(
    rows: &[RtcStatsRemoteOutboundRtpRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_i64(rows, |row| row.ssrc)?,
        optional_string(rows, |row| row.kind.as_deref())?,
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.codec_id.as_deref())?,
        optional_i64(rows, |row| row.packets_sent)?,
        optional_i64(rows, |row| row.bytes_sent)?,
        optional_string(rows, |row| row.local_id.as_deref())?,
        optional_f64(rows, |row| row.remote_timestamp)?,
        optional_i64(rows, |row| row.reports_sent)?,
        optional_f64(rows, |row| row.round_trip_time)?,
        optional_f64(rows, |row| row.total_round_trip_time)?,
        optional_i64(rows, |row| row.round_trip_time_measurements)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_data_channel` テーブルのバッチを作る
pub(crate) fn data_channel_batch(rows: &[RtcStatsDataChannelRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.label.as_deref())?,
        optional_string(rows, |row| row.protocol.as_deref())?,
        // 16 bit 整数は INT32 のカラムに入れる (ake に 16 bit 整数がない)
        optional_i32(rows, |row| row.data_channel_identifier.map(i32::from))?,
        optional_string(rows, |row| row.state.as_deref())?,
        optional_i64(rows, |row| row.messages_sent)?,
        optional_i64(rows, |row| row.bytes_sent)?,
        optional_i64(rows, |row| row.messages_received)?,
        optional_i64(rows, |row| row.bytes_received)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_transport` テーブルのバッチを作る
pub(crate) fn transport_batch(rows: &[RtcStatsTransportRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_i64(rows, |row| row.packets_sent)?,
        optional_i64(rows, |row| row.packets_received)?,
        optional_i64(rows, |row| row.bytes_sent)?,
        optional_i64(rows, |row| row.bytes_received)?,
        optional_string(rows, |row| row.ice_role.as_deref())?,
        optional_string(rows, |row| row.ice_state.as_deref())?,
        optional_string(rows, |row| row.dtls_state.as_deref())?,
        optional_string(rows, |row| row.dtls_role.as_deref())?,
        optional_string(rows, |row| row.selected_candidate_pair_id.as_deref())?,
        optional_i64(rows, |row| row.selected_candidate_pair_changes)?,
        optional_string(rows, |row| row.local_certificate_id.as_deref())?,
        optional_string(rows, |row| row.remote_certificate_id.as_deref())?,
        optional_string(rows, |row| row.tls_version.as_deref())?,
        optional_string(rows, |row| row.dtls_cipher.as_deref())?,
        optional_string(rows, |row| row.srtp_cipher.as_deref())?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_candidate_pair` テーブルのバッチを作る
pub(crate) fn candidate_pair_batch(
    rows: &[RtcStatsCandidatePairRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.local_candidate_id.as_deref())?,
        optional_string(rows, |row| row.remote_candidate_id.as_deref())?,
        optional_string(rows, |row| row.state.as_deref())?,
        optional_bool(rows, |row| row.nominated)?,
        optional_i64(rows, |row| row.packets_sent)?,
        optional_i64(rows, |row| row.packets_received)?,
        optional_i64(rows, |row| row.bytes_sent)?,
        optional_i64(rows, |row| row.bytes_received)?,
        optional_f64(rows, |row| row.current_round_trip_time)?,
        optional_f64(rows, |row| row.total_round_trip_time)?,
        optional_f64(rows, |row| row.available_outgoing_bitrate)?,
        optional_f64(rows, |row| row.available_incoming_bitrate)?,
        optional_i64(rows, |row| row.requests_sent)?,
        optional_i64(rows, |row| row.requests_received)?,
        optional_i64(rows, |row| row.responses_sent)?,
        optional_i64(rows, |row| row.responses_received)?,
        optional_i64(rows, |row| row.consent_requests_sent)?,
        optional_i64(rows, |row| row.packets_discarded_on_send)?,
        optional_i64(rows, |row| row.bytes_discarded_on_send)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_local_candidate` テーブルのバッチを作る
pub(crate) fn local_candidate_batch(
    rows: &[RtcStatsLocalCandidateRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.address.as_deref())?,
        optional_i32(rows, |row| {
            row.port.map(|port| i32::try_from(port).unwrap_or(i32::MAX))
        })?,
        optional_string(rows, |row| row.protocol.as_deref())?,
        optional_string(rows, |row| row.candidate_type.as_deref())?,
        optional_string(rows, |row| row.relay_protocol.as_deref())?,
        optional_string(rows, |row| row.url.as_deref())?,
        optional_string(rows, |row| row.network_type.as_deref())?,
        optional_i64(rows, |row| row.priority)?,
        optional_string(rows, |row| row.foundation.as_deref())?,
        optional_string(rows, |row| row.tcp_type.as_deref())?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_remote_candidate` テーブルのバッチを作る
pub(crate) fn remote_candidate_batch(
    rows: &[RtcStatsRemoteCandidateRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.transport_id.as_deref())?,
        optional_string(rows, |row| row.address.as_deref())?,
        optional_i32(rows, |row| {
            row.port.map(|port| i32::try_from(port).unwrap_or(i32::MAX))
        })?,
        optional_string(rows, |row| row.protocol.as_deref())?,
        optional_string(rows, |row| row.candidate_type.as_deref())?,
        optional_i64(rows, |row| row.priority)?,
        optional_string(rows, |row| row.foundation.as_deref())?,
        optional_string(rows, |row| row.tcp_type.as_deref())?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_peer_connection` テーブルのバッチを作る
pub(crate) fn peer_connection_batch(
    rows: &[RtcStatsPeerConnectionRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_i64(rows, |row| row.data_channels_opened)?,
        optional_i64(rows, |row| row.data_channels_closed)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_media_playout` テーブルのバッチを作る
pub(crate) fn media_playout_batch(
    rows: &[RtcStatsMediaPlayoutRow],
) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.kind.as_deref())?,
        optional_f64(rows, |row| row.synthesized_samples_duration)?,
        optional_i64(rows, |row| row.synthesized_samples_events)?,
        optional_f64(rows, |row| row.total_samples_duration)?,
        optional_f64(rows, |row| row.total_playout_delay)?,
        optional_i64(rows, |row| row.total_samples_count)?,
    ])
    .map_err(parquet)
}

/// `rtc_stats_certificate` テーブルのバッチを作る
pub(crate) fn certificate_batch(rows: &[RtcStatsCertificateRow]) -> Result<ColumnBatch, AkeError> {
    ColumnBatch::new(vec![
        required_i32(rows, |row| i32::try_from(row.instance_id).unwrap_or(0)),
        required_timestamp(rows, |row| row.timestamp),
        required_string(rows, |row| row.channel_id.as_str()),
        required_string(rows, |row| row.session_id.as_str()),
        required_string(rows, |row| row.connection_id.as_str()),
        optional_f64(rows, |row| row.rtc_timestamp)?,
        required_string(rows, |row| row.stats_type.as_str()),
        required_string(rows, |row| row.id.as_str()),
        optional_string(rows, |row| row.fingerprint.as_deref())?,
        optional_string(rows, |row| row.fingerprint_algorithm.as_deref())?,
        optional_string(rows, |row| row.issuer_certificate_id.as_deref())?,
    ])
    .map_err(parquet)
}
