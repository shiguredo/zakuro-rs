//! MOQT セッションの駆動 (SETUP 交換・複数トラックの PUBLISH・object 送信)
//!
//! `shiguredo_moqt` の `Session` は Sans I/O の状態機械であり、ワイヤの読み書きは
//! 呼び出し側の責務である。このモジュールは経路ごとのストリーム (QUIC / WebTransport over HTTP/3 / QMux) と
//! `Session` を 1 つのタスクで駆動し、publisher として複数のトラックへ object を送り続ける。
//!
//! トラックごとに bidi request stream を 1 本開くため、その受信方向はストリームごとの
//! タスクで読み、デコードしたメッセージをチャネルでメインタスクへ渡す (`Session` は
//! `&mut self` を要求するため、複数ストリームを select! で直接読むことができない)。
//!
//! 対応する仕様は draft-ietf-moq-transport-23 (MOQT) と draft-ietf-moq-loc-04 (LOC) である。
//! 節番号は将来の draft 改訂で変わる可能性がある。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use shiguredo_moqt::decoder::MessageDecoder;
use shiguredo_moqt::loc::{
    LocProperties, LocProperty, LocPropertyValue, PROP_TIMESCALE, PROP_TIMESTAMP,
};
use shiguredo_moqt::message::ControlMessage;
use shiguredo_moqt::message::common::TrackNamespace;
use shiguredo_moqt::message_parameter::MessageParameters;
use shiguredo_moqt::parameter::{
    DEFAULT_MAX_CONTROL_MESSAGE_SIZE, SETUP_OPTION_AUTHORITY, SETUP_OPTION_MOQT_IMPLEMENTATION,
    SETUP_OPTION_PATH, SetupOption, SetupOptionValue, SetupOptions,
};
use shiguredo_moqt::session::core::Session;
use shiguredo_moqt::session::types::{
    DataStreamId, DatagramAcceptance, RequestKind, RequestStreamEnd, SendRequestError,
    SessionEvent, TrackDataAcceptance, Transport,
};
use shiguredo_moqt::stream::datagram::ObjectDatagram;
use shiguredo_moqt::stream::decoder::{DecodedSubgroupObject, SubgroupStreamDecoder};
use shiguredo_moqt::stream::encode_control_stream_setup;
use shiguredo_moqt::stream::subgroup::{SubgroupHeader, SubgroupIdMode, SubgroupObject};
use shiguredo_moqt::track_properties::TrackProperties;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::stream::{
    MoqConnectionHandle, MoqDatagramReceiver, MoqRecvAcceptor, MoqRecvStream, MoqSendStream,
};
use super::transport::{MoqConnection, MoqTransport};
use crate::args::DeliveryMode;
use crate::error::{ErrorMessage, Result};

/// SETUP Option の MOQT_IMPLEMENTATION に載せる実装名
///
/// draft-ietf-moq-transport-23 §9.1.5 (MOQT IMPLEMENTATION) は実装名とバージョンに
/// 限ることを SHOULD としているため、クレートのバージョンを付ける。
const MOQT_IMPLEMENTATION_NAME: &[u8] =
    concat!("zakuro-moq/", env!("CARGO_PKG_VERSION")).as_bytes();

/// 読み込みバッファのサイズ
const READ_BUFFER_SIZE: usize = 16 * 1024;

/// セッションのタイマーを進める間隔
///
/// `Session::tick` は control message のタイムアウトや GOAWAY の猶予時間を評価する。
/// 送信タイミングの粒度には影響しないため 50ms で十分である。
const TICK_INTERVAL: Duration = Duration::from_millis(50);

/// stream type varint を読むための最大試行回数
///
/// varint は最大 8 バイトである。1 回の読み込みで最低 1 バイトは進むため、8 回で足りる。
const MAX_STREAM_TYPE_READS: usize = 8;

/// 送信状況をログに出す間隔
const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// SETUP の交換が完了するまでの上限
const ESTABLISH_TIMEOUT: Duration = Duration::from_secs(10);

/// PUBLISH の応答 (REQUEST_OK) を待つ上限 (ms)
///
/// `Session::set_control_message_timeout_ms` に設定する。期限切れは `CloseSession`
/// (CONTROL_MESSAGE_TIMEOUT) として通知されるため、再接続の経路へ戻れる。
const PUBLISH_ACCEPT_TIMEOUT_MS: u64 = 10_000;

/// subgroup stream への書き込みが連続で失敗したときに諦める回数
const MAX_CONSECUTIVE_WRITE_FAILURES: u32 = 5;

/// 通常のタイマージッタとして許容する遅れ
///
/// Tokio のタイマー起床は要求した時刻より遅れることがある。この範囲の遅れは
/// catch-up して、指定した Object レートを維持する。
const MAX_CATCH_UP_LAG: Duration = Duration::from_millis(100);

/// 遅れが大きい場合でも一度に追いつく Object 数の上限
///
/// 長時間の書き込み待ちなどで期日を大きく過ぎた場合に、Object を一気に送らないための
/// 上限である。遅れの許容量は `MAX_CATCH_UP_LAG` とこの Object 数分の短い方にする。
const MAX_CATCH_UP_OBJECTS: u32 = 1_000;

/// payload の先頭に置く遅延計測用タイムスタンプの長さ
const LATENCY_TIMESTAMP_LEN: usize = 8;

/// subscription ごとに保持する遅延サンプルの上限
const MAX_LATENCY_SAMPLES: usize = 200_000;

/// LOC の Timestamp に使うタイムスケール (1 秒 = 1,000,000)
const LOC_TIMESCALE: u64 = 1_000_000;

/// publish するトラック 1 本の設定
#[derive(Debug, Clone)]
pub(crate) struct TrackConfig {
    /// Track Name (仮想クライアントごとに一意化済み)
    pub(crate) name: String,
    /// 1 秒あたりに送る object 数
    pub(crate) object_rate: f64,
    /// 1 object の payload サイズ (バイト)
    pub(crate) object_size: usize,
    /// object の配送方式
    pub(crate) delivery: DeliveryMode,
}

/// PUBLISH するトラックと object の設定
pub(crate) struct SessionConfig<'a> {
    /// インスタンス ID
    pub(crate) instance_id: u32,
    /// 仮想クライアント ID
    pub(crate) vc_id: u32,
    /// Track Namespace
    pub(crate) namespace: &'a str,
    /// publish するトラック
    pub(crate) tracks: &'a [TrackConfig],
    /// SETUP の AUTHORITY に載せる値
    pub(crate) authority: &'a str,
    /// SETUP の PATH に載せる値
    pub(crate) path: &'a str,
    /// object の payload (最大サイズで 1 つ作り、トラック間で共有する)
    pub(crate) payload: Arc<[u8]>,
    /// datagram 配送で送る object 1 個のサイズ上限 (バイト)
    pub(crate) datagram_max_size: usize,
    /// subscribe するトラックの Full Track Name (空なら購読しない)
    pub(crate) subscribe_tracks: &'a [String],
    /// 受信 payload が zakuro-moq の publisher のパターンと一致するかを検査する
    pub(crate) verify_payload: bool,
    /// GOAWAY を受信したときに新セッションへ移行するか
    ///
    /// false のときは従来どおり peer がセッションを閉じるまで publish を続け、
    /// その後の再接続判断は呼び出し側のリトライ経路に任せる。
    pub(crate) migrate_on_goaway: bool,
    /// Ake のセッション集計書き込み間隔
    pub(crate) ake_interval: Duration,
}

/// MOQT セッションが終了した理由
pub(crate) enum SessionEnd {
    /// 移行せずに終了した
    Closed,
    /// peer の GOAWAY により新セッションへ移行する
    Migrated {
        /// 移行先セッション URI (空なら現在の URI を再利用する)
        new_session_uri: Vec<u8>,
        /// GOAWAY の Timeout (ms)
        timeout_ms: u64,
    },
}

/// subscribe 中のトラックの状態
struct SubscriptionState {
    /// Full Track Name
    name: String,
    /// SUBSCRIBE の Request ID (送信後に設定する)
    request_id: Option<u64>,
    /// SUBSCRIBE_OK を受信したか
    accepted: bool,
    /// SUBSCRIBE_OK で確定した Track Alias (受信 object の帰属表示に使う)
    track_alias: Option<u64>,
    /// 受信した object 数
    received_objects: u64,
    /// 受信した payload の合計バイト数
    received_bytes: u64,
    /// payload のパターン検査に失敗した数 (`--verify-payload` 指定時のみ)
    mismatched_payloads: u64,
    /// payload の送信時刻と受信時刻の差 (ns)
    latencies: Vec<u64>,
}

impl SubscriptionState {
    /// 購読状態を作る
    fn new(name: String) -> Self {
        Self {
            name,
            request_id: None,
            accepted: false,
            track_alias: None,
            received_objects: 0,
            received_bytes: 0,
            mismatched_payloads: 0,
            latencies: Vec::new(),
        }
    }
}

/// data stream 読みタスクからメインタスクへ渡すメッセージ
enum DataMessage {
    /// uni stream の種別が判明した
    StreamType {
        /// 対象 stream の DataStreamId
        stream_id: DataStreamId,
        /// stream type の varint 値
        stream_type: u64,
    },
    /// SUBGROUP_HEADER をデコードした
    Header {
        /// 対象 stream の DataStreamId
        stream_id: DataStreamId,
        /// デコードしたヘッダ
        header: Box<SubgroupHeader>,
    },
    /// SUBGROUP_OBJECT を 1 つ受け取った
    Object {
        /// 対象 stream の DataStreamId
        stream_id: DataStreamId,
        /// デコードした object
        object: Box<DecodedSubgroupObject>,
        /// payload の長さ (バイト)
        payload_length: u64,
        /// payload が期待するパターンと一致したか (`--verify-payload` 指定時のみ検査)
        payload_ok: bool,
        /// payload の送信時刻と受信時刻の差 (ns、`--verify-payload` 指定時のみ)
        latency_ns: Option<u64>,
    },
    /// stream が終端した
    Closed {
        /// 対象 stream の DataStreamId
        stream_id: DataStreamId,
    },
    /// peer が送信方向を reset した
    Reset {
        /// 対象 stream の DataStreamId
        stream_id: DataStreamId,
        /// peer が指定したエラーコード
        error_code: u64,
    },
    /// 読み込みに失敗した (stream は破棄する)
    Failed {
        /// 対象 stream の DataStreamId
        stream_id: DataStreamId,
        /// 失敗の理由
        reason: String,
    },
}

/// ストリーム読みタスクからメインタスクへ渡すメッセージ
enum RequestMessage {
    /// 受信した制御メッセージ
    Message {
        /// 対象 request の Request ID
        request_id: u64,
        /// 受信したメッセージ
        message: ControlMessage,
    },
    /// peer が送信方向を閉じた
    Closed {
        /// 対象 request の Request ID
        request_id: u64,
        /// FIN または reset
        end: RequestStreamEnd,
    },
}

/// peer の制御ストリームから受信した GOAWAY の内容
///
/// draft-ietf-moq-transport-23 §9.2 (GOAWAY): New Session URI が空の場合は現在の URI を
/// 再利用する。移行の実行可否は `SessionConfig::migrate_on_goaway` と token の状態で
/// `should_migrate` が判断する。
struct GoawayInfo {
    /// 移行先セッション URI
    new_session_uri: Vec<u8>,
    /// GOAWAY の Timeout (ms)
    timeout_ms: u64,
}

/// セッション中に変化する状態
///
/// `drain_events` が `Session` のイベントを処理しながら更新する。
struct SessionState {
    /// 自側の制御ストリーム (GOAWAY を書く)
    control_send: MoqSendStream,
    /// 接続のハンドル (request stream の open と接続の close に使う)
    connection_handle: MoqConnectionHandle,
    /// 自側が開始した bidi request stream の送信方向 (Request ID ごと)
    request_sends: HashMap<u64, MoqSendStream>,
    /// セッションが確立したか (両側の SETUP が完了したか)
    established: bool,
    /// peer からセッション終了を通知された場合の理由
    closed_reason: Option<String>,
    /// 制御ストリームが閉じられたか
    control_closed: bool,
    /// Session が要求した data stream の reset (I/O 層が実行する)
    ///
    /// 同じ `drain_events` の中で複数トラックの reset が届くため、1 件ずつ処理できるよう
    /// 配列で持つ。
    reset_data_streams: Vec<(DataStreamId, u64)>,
    /// セッション確立を通知するチャネル (呼び出し側が待ち合わせに使う)
    established_notify: Option<tokio::sync::oneshot::Sender<()>>,
    /// peer の制御ストリームから受信した GOAWAY (受信していなければ None)
    goaway: Option<GoawayInfo>,
}

/// 1 本のトラックへ object を送り続ける publisher
struct Publisher {
    /// トラックの設定
    config: TrackConfig,
    /// PUBLISH の Request ID (送信後すぐ設定する)
    request_id: Option<u64>,
    /// PUBLISH に使う Track Alias
    track_alias: u64,
    /// PUBLISH が受理されたか
    accepted: bool,
    /// Forward State (1 のときだけ object を送る)
    ///
    /// draft-ietf-moq-transport-23 §3.1.1 (Pausing Subscriptions): "The publisher does
    /// not send Objects on a paused subscription, and does send them when it is not paused."
    /// FORWARD は request (トラック) 単位の値であるため、トラックごとに保持する。
    forward: bool,
    /// 次に object を送る時刻
    next_send: tokio::time::Instant,
    /// object を送る周期
    period: Duration,
    /// 開いている subgroup stream (FIN で閉じた後は `None`)
    stream: Option<MoqSendStream>,
    /// 開いている subgroup stream の DataStreamId
    stream_id: Option<DataStreamId>,
    /// 現在の Group ID
    group_id: u64,
    /// 現在の Group 内で次に送る Object ID
    object_id: u64,
    /// 現在の subgroup stream で直前に送った Object ID
    prev_object_id: Option<u64>,
    /// 1 Group あたりの object 数 (約 1 秒分)
    objects_per_group: u64,
    /// これまでに送った object 数 (Timestamp の算出に使う)
    sent_objects: u64,
    /// object のヘッダと payload を組み立てる再利用バッファ
    scratch: Vec<u8>,
    /// subgroup stream への書き込みが連続で失敗した回数
    consecutive_write_failures: u32,
    /// datagram 配送で送る object 1 個のサイズ上限 (バイト)
    datagram_max_size: usize,
    /// payload の先頭に送信時刻を載せ、購読側で遅延を測る
    ///
    /// `--verify-payload` と同時に使う。payload の先頭 8 バイトを UNIX 時刻 (ns) に
    /// 置き換え、残りを従来のパターンにする。
    verify_payload: bool,
}

impl Publisher {
    /// publisher を作る
    fn new(
        config: TrackConfig,
        track_alias: u64,
        now: tokio::time::Instant,
        datagram_max_size: usize,
    ) -> Self {
        let period = Duration::from_secs_f64(1.0 / config.object_rate);
        let objects_per_group = config.object_rate.round().max(1.0) as u64;
        Self {
            config,
            request_id: None,
            track_alias,
            accepted: false,
            forward: true,
            next_send: now,
            period,
            stream: None,
            stream_id: None,
            group_id: 0,
            object_id: 0,
            prev_object_id: None,
            objects_per_group,
            sent_objects: 0,
            scratch: Vec::new(),
            consecutive_write_failures: 0,
            datagram_max_size,
            verify_payload: false,
        }
    }

    /// 送信すべき時刻かどうか
    fn is_due(&self, now: tokio::time::Instant) -> bool {
        self.accepted && self.forward && now >= self.next_send
    }

    /// 次に送信する時刻を返す (未受理・Forward State 0 の間は `None`)
    fn deadline(&self) -> Option<tokio::time::Instant> {
        if self.accepted && self.forward {
            Some(self.next_send)
        } else {
            None
        }
    }

    /// PUBLISH が受理されたときに呼ぶ
    fn on_accepted(&mut self, request_id: u64) {
        self.request_id = Some(request_id);
        self.accepted = true;
        // 受理直後は待たずに送り始める
        self.next_send = tokio::time::Instant::now();
    }

    /// Forward State を更新し、送信予定を調整する
    ///
    /// Forward State 1 に戻ったときに、止まっていた分を一気に送らないよう現在時刻から
    /// 仕切り直す。
    fn on_forward_changed(&mut self, forward: bool) {
        self.forward = forward;
        if forward {
            let now = tokio::time::Instant::now();
            if self.next_send < now {
                self.next_send = now;
            }
        }
    }

    /// 次の object を 1 つ送る
    ///
    /// # Errors
    ///
    /// ストリームの open に失敗した場合、または `Session` が object の送信を拒否した場合は
    /// エラーになる。書き込みの失敗は stream の終端として扱い、次の Group から送り直す。
    async fn send_next_object(
        &mut self,
        session: &mut Session,
        handle: &mut MoqConnectionHandle,
        payload: &Arc<[u8]>,
        objects_sent: &AtomicU64,
    ) -> Result<()> {
        let request_id = self
            .request_id
            .expect("logical invariant: send_next_object is called only after publish is sent");

        // datagram 配送は subgroup stream を開かず、object ごとに OBJECT_DATAGRAM を送る
        if self.config.delivery == DeliveryMode::Datagram {
            return self
                .send_next_datagram(session, handle, payload, objects_sent)
                .await;
        }

        // Group の終わりに達していたら FIN で閉じ、次の Group へ進む
        if self.object_id >= self.objects_per_group {
            self.close_stream(session).await;
            self.group_id += 1;
            self.object_id = 0;
            self.prev_object_id = None;
        }

        // 最初の object を送る前に subgroup stream を開く
        if self.stream.is_none() {
            let mut stream = handle.open_send_stream().await.map_err(|e| {
                ErrorMessage::new(format!("subgroup stream の open に失敗しました: {e}"))
            })?;
            let stream_id = DataStreamId(stream.id());
            let header = SubgroupHeader {
                track_alias: self.track_alias,
                group_id: self.group_id,
                // Subgroup は Group 内で 1 本に固定する (Subgroup ID 0)
                subgroup_id: SubgroupIdMode::Zero,
                // DEFAULT_PRIORITY bit を立て、優先度はトラックの既定値に任せる
                publisher_priority: None,
                has_properties: true,
                end_of_group: false,
                first_object: true,
            };
            session
                .send_subgroup_header(stream_id, request_id, &header)
                .map_err(|e| {
                    ErrorMessage::new(format!("SUBGROUP_HEADER の登録に失敗しました: {e:?}"))
                })?;
            // SUBGROUP_HEADER の先頭 varint がそのまま stream type になる
            stream.write_all(&header.encode()).await.map_err(|e| {
                ErrorMessage::new(format!("SUBGROUP_HEADER の送信に失敗しました: {e}"))
            })?;
            self.stream = Some(stream);
            self.stream_id = Some(stream_id);
            self.prev_object_id = None;
        }

        let stream_id = self
            .stream_id
            .expect("logical invariant: subgroup stream is opened above");
        let object_id = self.object_id;
        let object_id_delta = object_id_delta(self.prev_object_id, object_id);

        let properties = build_loc_properties(self.sent_objects, self.config.object_rate);
        let properties_bytes = properties.encode().map_err(|e| {
            ErrorMessage::new(format!("LOC プロパティのエンコードに失敗しました: {e:?}"))
        })?;

        // Session への登録はワイヤへ書く前に行う。フィルタ不通過の場合はワイヤへ出さない
        // (draft-ietf-moq-transport-23 §3.3.3 (Combining Filters))
        if let Err(e) = session.send_subgroup_object(stream_id, object_id, Some(&properties_bytes))
        {
            if matches!(e, SendRequestError::LocalFilterMismatch) {
                // フィルタ不通過でワイヤへ出さない場合も次の送信時刻を進める。進めないと
                // 直後のループで再び期日到来と判定され、sleep せずに回り続ける
                self.object_id += 1;
                self.advance_next_send();
                return Ok(());
            }
            return Err(
                ErrorMessage::new(format!("SUBGROUP_OBJECT の登録に失敗しました: {e:?}")).into(),
            );
        }

        let payload_bytes = &payload[..self.config.object_size];
        let mut buf = std::mem::take(&mut self.scratch);
        buf.clear();
        SubgroupObject {
            object_id_delta,
            payload_length: payload_bytes.len() as u64,
            status: None,
        }
        .encode(true, Some(&properties_bytes), &mut buf)
        .map_err(|e| {
            ErrorMessage::new(format!("SUBGROUP_OBJECT のエンコードに失敗しました: {e:?}"))
        })?;
        let payload_start = buf.len();
        buf.extend_from_slice(payload_bytes);
        self.stamp_payload(&mut buf, payload_start, payload_bytes.len());

        let write_result = {
            let stream = self
                .stream
                .as_mut()
                .expect("logical invariant: subgroup stream is opened above");
            stream.write_all(&buf).await
        };
        self.scratch = buf;
        if let Err(e) = write_result {
            return self.on_stream_write_failure(session, stream_id, e);
        }

        self.consecutive_write_failures = 0;
        self.prev_object_id = Some(object_id);
        self.object_id += 1;
        self.sent_objects += 1;
        objects_sent.fetch_add(1, Ordering::Relaxed);

        self.advance_next_send();
        Ok(())
    }

    /// 次の object を OBJECT_DATAGRAM で 1 つ送る
    ///
    /// datagram には subgroup stream の FIN に相当する Group 終端の通知が無いため、
    /// Group の最終 object に END_OF_GROUP bit を立てる
    /// (draft-ietf-moq-transport-23 §11.2.1 (Object Datagram))。
    ///
    /// # Errors
    ///
    /// datagram のサイズが上限を超える場合、または datagram を送信できない場合は
    /// エラーになる。
    async fn send_next_datagram(
        &mut self,
        session: &mut Session,
        handle: &mut MoqConnectionHandle,
        payload: &Arc<[u8]>,
        objects_sent: &AtomicU64,
    ) -> Result<()> {
        let request_id = self
            .request_id
            .expect("logical invariant: send_next_datagram is called only after publish is sent");

        // Group の終わりに達していたら次の Group へ進む (datagram では stream を閉じない)
        if self.object_id >= self.objects_per_group {
            self.group_id += 1;
            self.object_id = 0;
        }

        let object_id = self.object_id;
        // 最終 object に END_OF_GROUP を立て、subgroup stream の FIN に相当させる
        let end_of_group = is_end_of_group(object_id, self.objects_per_group);

        let properties = build_loc_properties(self.sent_objects, self.config.object_rate);
        let properties_bytes = properties.encode().map_err(|e| {
            ErrorMessage::new(format!("LOC プロパティのエンコードに失敗しました: {e:?}"))
        })?;
        let header = ObjectDatagram {
            track_alias: self.track_alias,
            group_id: self.group_id,
            object_id,
            // DEFAULT_PRIORITY bit を立て、優先度はトラックの既定値に任せる
            publisher_priority: None,
            properties_data: Some(properties_bytes.clone()),
            end_of_group,
            status: None,
        }
        .encode()
        .map_err(|e| {
            ErrorMessage::new(format!("OBJECT_DATAGRAM のエンコードに失敗しました: {e:?}"))
        })?;

        let payload_bytes = &payload[..self.config.object_size];
        // datagram は分割できず、経路の上限を超えた object は通知なく破棄される
        // (draft-ietf-moq-transport-23 §11.2 (Datagrams))。送信前に判定してエラーにする
        let datagram_size = header.len() + payload_bytes.len();
        if datagram_size > self.datagram_max_size {
            return Err(ErrorMessage::new(format!(
                "OBJECT_DATAGRAM が --datagram-max-size を超えました (track={} object_id={} size={} max={})",
                self.config.name,
                object_id,
                datagram_size,
                self.datagram_max_size,
            ))
            .into());
        }

        // Session への登録はワイヤへ送る前に行う。フィルタ不通過の場合はワイヤへ出さない
        // (draft-ietf-moq-transport-23 §3.3.3 (Combining Filters))
        if let Err(e) = session.send_object_datagram(
            request_id,
            self.group_id,
            object_id,
            Some(properties_bytes),
            None,
            end_of_group,
        ) {
            if matches!(e, SendRequestError::LocalFilterMismatch) {
                // フィルタ不通過でワイヤへ出さない場合も次の送信時刻を進める。進めないと
                // 直後のループで再び期日到来と判定され、sleep せずに回り続ける
                self.object_id += 1;
                self.advance_next_send();
                return Ok(());
            }
            return Err(
                ErrorMessage::new(format!("OBJECT_DATAGRAM の登録に失敗しました: {e:?}")).into(),
            );
        }

        let mut buf = std::mem::take(&mut self.scratch);
        buf.clear();
        buf.extend_from_slice(&header);
        let payload_start = buf.len();
        buf.extend_from_slice(payload_bytes);
        self.stamp_payload(&mut buf, payload_start, payload_bytes.len());
        let send_result = handle.send_datagram(&buf).await;
        self.scratch = buf;
        send_result.map_err(|e| {
            ErrorMessage::new(format!(
                "OBJECT_DATAGRAM の送信に失敗しました (track={}): {e}",
                self.config.name,
            ))
        })?;

        self.object_id += 1;
        self.sent_objects += 1;
        objects_sent.fetch_add(1, Ordering::Relaxed);

        self.advance_next_send();
        Ok(())
    }

    /// 次の送信時刻を 1 周期進める
    ///
    /// 遅れが許容範囲を超えた場合は現在時刻から仕切り直す
    fn advance_next_send(&mut self) {
        self.advance_next_send_at(tokio::time::Instant::now());
    }

    /// 現在時刻を指定して次の送信時刻を進める
    fn advance_next_send_at(&mut self, now: tokio::time::Instant) {
        let mut next = self.next_send + self.period;
        // Object 数上限と時間上限の短い方を使う。高レートでは Object 数でバーストを抑え、
        // 低レートでは時間で抑える。
        let object_limit = self.period.mul_f64(f64::from(MAX_CATCH_UP_OBJECTS));
        let catch_up = object_limit.min(MAX_CATCH_UP_LAG);
        if next + catch_up < now {
            next = now + self.period;
        }
        self.next_send = next;
    }

    /// payload の先頭に送信時刻を書き込む
    ///
    /// `--verify-payload` では購読側がこの値と受信時刻の差を遅延として記録する。
    /// payload が 8 バイト未満の場合は従来のパターンのまま送る。
    fn stamp_payload(&self, buf: &mut [u8], payload_start: usize, payload_len: usize) {
        if !self.verify_payload || payload_len < LATENCY_TIMESTAMP_LEN {
            return;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        buf[payload_start..payload_start + LATENCY_TIMESTAMP_LEN]
            .copy_from_slice(&now.to_be_bytes());
    }

    /// 開いている subgroup stream を FIN で閉じる
    async fn close_stream(&mut self, session: &mut Session) {
        if let (Some(stream), Some(stream_id)) = (self.stream.as_mut(), self.stream_id) {
            let _ = session.send_data_stream_closed(stream_id, RequestStreamEnd::Fin);
            let _ = stream.finish().await;
        }
        self.stream = None;
        self.stream_id = None;
    }

    /// Session が要求した data stream の reset を実行する
    async fn reset_stream(
        &mut self,
        session: &mut Session,
        stream_id: DataStreamId,
        error_code: u64,
    ) {
        if self.stream_id != Some(stream_id) {
            return;
        }
        if let Some(stream) = self.stream.as_mut() {
            let _ = stream.reset(error_code).await;
        }
        self.stream = None;
        self.stream_id = None;
        let _ = session.send_data_stream_closed(
            stream_id,
            RequestStreamEnd::Reset {
                error_code: Some(error_code),
                reliable_size: None,
            },
        );
        // reset された Subgroup を再オープンすると Session が拒否することがある
        // (draft-ietf-moq-transport-23 §11.3.2 (Closing Subgroup Streams))。次の Group へ
        // 進めて、新しい Subgroup として送り直す
        self.group_id += 1;
        self.object_id = 0;
        self.prev_object_id = None;
    }

    /// subgroup stream への書き込みが失敗したときの処理
    ///
    /// peer が STOP_SENDING を送ると QUIC 層は送信側を reset 状態にし、以降の書き込みは
    /// 失敗する。QUIC 直接接続と WebTransport の経路は STOP_SENDING / WT_STOP_SENDING の
    /// アプリケーションエラーコードを [`StreamReset`](super::StreamReset) として書き込み
    /// エラーに載せるため、それを Session へ渡す (QMux は公開 API から観測できないため
    /// `None` になる)。書き込み失敗を stream の終端とみなして Session へ
    /// 通知し (draft-ietf-moq-transport-23 §11.3.2)、次の Group を新しい stream で送り直す。
    fn on_stream_write_failure(
        &mut self,
        session: &mut Session,
        stream_id: DataStreamId,
        cause: std::io::Error,
    ) -> Result<()> {
        // 第 2 引数は peer が STOP_SENDING に載せたアプリケーションエラーコードである
        let _ = session.recv_data_stream_stop_sending(stream_id, stream_reset_code(&cause));
        self.stream = None;
        self.stream_id = None;
        self.group_id += 1;
        self.object_id = 0;
        self.prev_object_id = None;
        self.consecutive_write_failures += 1;
        if self.consecutive_write_failures >= MAX_CONSECUTIVE_WRITE_FAILURES {
            return Err(ErrorMessage::new(format!(
                "subgroup stream への書き込みが連続で失敗しました (track={}): {cause}",
                self.config.name,
            ))
            .into());
        }
        tracing::warn!(
            "MOQT: subgroup stream write failed (track={}): {cause}; retrying with the next group",
            self.config.name,
        );
        Ok(())
    }
}

/// すべての publication が受理されるか、PUBLISH をまだ送っていない状態か
///
/// relay が publisher を登録する前に同じトラックへの SUBSCRIBE を受けると
/// REQUEST_ERROR (publisher なし) で拒否されるため、SUBSCRIBE を送る前に
/// この条件を満たしているか確認する。
fn publishers_ready_for_subscribe(publishers: &[Publisher]) -> bool {
    publishers
        .iter()
        .all(|publisher| publisher.request_id.is_none() || publisher.accepted)
}

/// SUBGROUP_OBJECT に載せる Object ID Delta を求める
///
/// draft-ietf-moq-transport-23 §11.3.1 (Subgroup Header): 最初の Object は絶対 ID を送り、
/// 以降は直前の Object ID との差から 1 を引いた Delta を送る。受信側は「直前の Object ID +
/// Delta + 1」で絶対 ID を復元するため、フィルタで送らなかった Object があっても Delta が
/// その分を吸収する (直前 ID は実際に送った Object のものだけを渡すこと)。
///
/// この節番号・規則は draft 由来であり将来の draft 改版で変わる可能性がある。
fn object_id_delta(prev_object_id: Option<u64>, object_id: u64) -> u64 {
    match prev_object_id {
        Some(prev) => object_id - prev - 1,
        None => object_id,
    }
}

/// OBJECT_DATAGRAM に END_OF_GROUP bit を立てる object かどうかを返す
///
/// datagram には subgroup stream の FIN に相当する Group 終端の通知が無いため、Group の
/// 最終 object に END_OF_GROUP bit を立てる (draft-ietf-moq-transport-23 §11.2.1
/// (Object Datagram))。bit は「同じ Group ID で、この Object ID より大きい Object は
/// 存在しない」ことを宣言する。
fn is_end_of_group(object_id: u64, objects_per_group: u64) -> bool {
    object_id + 1 == objects_per_group
}

/// GOAWAY を受信していて、新セッションへ移行する条件を満たすか
///
/// 移行が無効な場合と、プロセス終了 (token キャンセル) の場合は移行しない。
fn should_migrate(has_goaway: bool, migrate_on_goaway: bool, cancelled: bool) -> bool {
    has_goaway && migrate_on_goaway && !cancelled
}

/// MOQT セッションを確立し、publisher として object を送り続ける
///
/// `token` がキャンセルされるか、peer がセッションを閉じるか、transport が失敗するまで
/// 戻らない。GOAWAY を受信して新セッションへ移行する設定の場合は、旧セッションを
/// 終了処理して [`SessionEnd::Migrated`] を返す。
///
/// # Errors
///
/// 接続が確立できない場合、MOQT のメッセージが不正な場合、ストリームの読み書きに
/// 失敗した場合はエラーになる。
pub(crate) async fn run(
    connection: MoqConnection,
    config: &SessionConfig<'_>,
    token: &CancellationToken,
    established_notify: Option<tokio::sync::oneshot::Sender<()>>,
    objects_sent: Arc<AtomicU64>,
    receive_counters: ReceiveCounters,
) -> Result<SessionEnd> {
    // 下位トランスポートは SETUP の AUTHORITY / PATH の扱いと、data stream の ID 空間にだけ
    // 影響する。QMux は native QUIC と同じく AUTHORITY / PATH を送る。
    // WebTransport (HTTP/3 / HTTP/2) では CONNECT が接続先を運ぶため送らない
    let transport = match connection.transport() {
        MoqTransport::Quic => Transport::Quic,
        MoqTransport::WtH3 | MoqTransport::WtH2 => Transport::WebTransport,
        MoqTransport::Qmux => Transport::Qmux,
    };
    let (mut handle, mut recv_acceptor, mut bidi_acceptor, datagram_receiver) = connection.split();

    // Forward State 0 の間は object を送らないため、無通信で idle timeout に達しないよう
    // keep-alive を有効にする。QMux は PING を送るタスクを起動する
    handle
        .keep_alive(token)
        .await
        .map_err(|e| ErrorMessage::new(format!("keep-alive の有効化に失敗しました: {e}")))?;

    let mut session = Session::new_client(transport, build_setup_options(config, transport))
        .map_err(|e| ErrorMessage::new(format!("MOQT セッションの生成に失敗しました: {e:?}")))?;

    // 自側の制御ストリームを開き、SETUP を送る。制御ストリームの先頭 varint は
    // SETUP メッセージの Type (0x2F00) が stream type を兼ねるため、SETUP のエンコード結果を
    // そのまま書く (stream type を別途前置しない)
    // (draft-ietf-moq-transport-23 §6.4.1 (Unidirectional Streams) / §9.1 (SETUP))
    let mut control_send = handle
        .open_send_stream()
        .await
        .map_err(|e| ErrorMessage::new(format!("制御ストリームの open に失敗しました: {e}")))?;
    let setup_message = take_setup_message(&mut session)?;
    control_send
        .write_all(
            &encode_control_stream_setup(&setup_message, DEFAULT_MAX_CONTROL_MESSAGE_SIZE)
                .map_err(|e| {
                    ErrorMessage::new(format!("SETUP のエンコードに失敗しました: {e:?}"))
                })?,
        )
        .await
        .map_err(|e| ErrorMessage::new(format!("SETUP の送信に失敗しました: {e}")))?;

    // peer の制御ストリームを受ける
    let accepted = tokio::time::timeout(
        ESTABLISH_TIMEOUT,
        accept_control_stream(&mut recv_acceptor, token),
    )
    .await
    .map_err(|_| {
        ErrorMessage::new("MOQT の制御ストリームを受信できませんでした (上限時間を超過)")
    })?;
    let (mut peer_control, peer_stream_type, mut control_decoder) = accepted?;

    // request stream の受信方向はストリームごとのタスクで読み、メッセージをチャネルで受ける
    let (request_tx, mut request_rx) = mpsc::channel::<RequestMessage>(256);

    let mut state = SessionState {
        control_send,
        connection_handle: handle.clone(),
        request_sends: HashMap::new(),
        established: false,
        closed_reason: None,
        control_closed: false,
        reset_data_streams: Vec::new(),
        established_notify,
        goaway: None,
    };
    session
        .recv_control_stream_type(peer_stream_type)
        .map_err(|e| ErrorMessage::new(format!("制御ストリーム種別の通知に失敗しました: {e:?}")))?;
    recv_control_messages(&mut session, &mut control_decoder)?;
    drain_events(&mut session, &mut state, None, None, &request_tx, token).await?;

    // トラックごとの publisher を作る (Track Alias は 1 から順に払い出す)
    let now = tokio::time::Instant::now();
    let mut publishers: Vec<Publisher> = config
        .tracks
        .iter()
        .enumerate()
        .map(|(i, track)| {
            let mut publisher =
                Publisher::new(track.clone(), i as u64 + 1, now, config.datagram_max_size);
            publisher.verify_payload = config.verify_payload;
            publisher
        })
        .collect();

    // 購読するトラック (Full Track Name は呼び出し側で解決済み)
    let mut subscriptions: Vec<SubscriptionState> = config
        .subscribe_tracks
        .iter()
        .map(|name| SubscriptionState::new(name.clone()))
        .collect();

    // 購読しているトラックの object は datagram でも届く
    // (draft-ietf-moq-transport-23 §11.2 (Datagrams))。publish 専用のセッションでは
    // datagram を受信する必要が無いため、購読がある場合だけ受信する
    let mut datagram_receive = DatagramReceiveState {
        receiver: if subscriptions.is_empty() {
            None
        } else {
            Some(datagram_receiver)
        },
    };

    // 受信した uni data stream はストリームごとのタスクで読み、ここで受ける
    let (data_tx, mut data_rx) = mpsc::channel::<DataMessage>(256);
    // 受信中の stream がどの Track Alias のものか (object の帰属判定に使う)
    let mut stream_aliases: HashMap<DataStreamId, u64> = HashMap::new();

    let mut control_buf = vec![0u8; READ_BUFFER_SIZE];
    let mut tick_timer = tokio::time::interval(TICK_INTERVAL);
    tick_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut progress_timer = tokio::time::interval(PROGRESS_INTERVAL);
    progress_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    progress_timer.tick().await;
    let mut ake_timer = tokio::time::interval(config.ake_interval);
    ake_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ake_timer.tick().await;

    let start = tokio::time::Instant::now();
    let establish_deadline = tokio::time::sleep(ESTABLISH_TIMEOUT);
    tokio::pin!(establish_deadline);
    // PUBLISH の受理待ちをログに出すのは 1 回だけにする
    let mut logged_publish_wait = false;

    loop {
        // GOAWAY を観測済みの場合 (SETUP 直後の drain など) は、次の select を待たずに
        // 移行する。初回 tick を待つと移行判定が tick 間隔 (50ms) だけ遅れるため
        if should_migrate(
            state.goaway.is_some(),
            config.migrate_on_goaway,
            token.is_cancelled(),
        ) {
            break;
        }

        // 次に object を送る時刻 (全トラックの最小値) を求める
        let next_deadline = publishers.iter().filter_map(|p| p.deadline()).min();

        tokio::select! {
            biased;
            _ = token.cancelled() => break,
            _ = &mut establish_deadline, if !state.established => {
                return Err(ErrorMessage::new(
                    "MOQT セッションが確立しませんでした (SETUP の交換が完了しない)",
                )
                .into());
            }
            _ = tick_timer.tick() => {
                let now_ms = start.elapsed().as_millis() as u64;
                session.tick(now_ms);
                drain_events(
                    &mut session,
                    &mut state,
                    Some(&mut publishers),
                    Some(&mut subscriptions),
                    &request_tx,
                    token,
                )
                .await?;
            }
            _ = ake_timer.tick() => {
                record_session_summaries(config, &subscriptions, &receive_counters);
            }
            read = peer_control.read(&mut control_buf), if !state.control_closed => {
                let size = read.map_err(|e| ErrorMessage::new(format!("制御ストリームの読み込みに失敗しました: {e}")))?;
                if size == 0 {
                    // draft-ietf-moq-transport-23 §6.3 (Session initialization): control stream は
                    // セッション中に閉じてはならない
                    state.control_closed = true;
                    session
                        .recv_control_stream_closed(RequestStreamEnd::Fin)
                        .map_err(|e| ErrorMessage::new(format!("制御ストリームの終端処理に失敗しました: {e:?}")))?;
                } else {
                    control_decoder.push(&control_buf[..size]);
                    recv_control_messages(&mut session, &mut control_decoder)?;
                }
                drain_events(
                    &mut session,
                    &mut state,
                    Some(&mut publishers),
                    Some(&mut subscriptions),
                    &request_tx,
                    token,
                )
                .await?;
            }
            maybe = request_rx.recv() => {
                match maybe {
                    Some(RequestMessage::Message { request_id, message }) => {
                        session.recv_stream_message(request_id, message).map_err(|e| {
                            ErrorMessage::new(format!("request メッセージの受理に失敗しました: {e:?}"))
                        })?;
                    }
                    Some(RequestMessage::Closed { request_id, end }) => {
                        if let Err(e) = session.recv_request_stream_closed(request_id, end) {
                            tracing::warn!(
                                "MOQT: request stream closed with an error: request_id={} error={:?}",
                                request_id,
                                e,
                            );
                        }
                    }
                    None => break,
                }
                drain_events(
                    &mut session,
                    &mut state,
                    Some(&mut publishers),
                    Some(&mut subscriptions),
                    &request_tx,
                    token,
                )
                .await?;
            }
            _ = sleep_until_optional(next_deadline) => {
                let now = tokio::time::Instant::now();
                for publisher in publishers.iter_mut() {
                    if publisher.is_due(now) {
                        publisher
                            .send_next_object(&mut session, &mut handle, &config.payload, &objects_sent)
                            .await?;
                    }
                }
            }
            maybe = data_rx.recv() => {
                let Some(message) = maybe else { break };
                match message {
                    DataMessage::StreamType { stream_id, stream_type } => {
                        session
                            .recv_data_stream_type(stream_id, stream_type)
                            .map_err(|e| ErrorMessage::new(format!("data stream 種別の登録に失敗しました: {e:?}")))?;
                    }
                    DataMessage::Header { stream_id, header } => {
                        match session.recv_subgroup_header(stream_id, &header) {
                            Ok(_) => {
                                // 受信 object の帰属 (どのトラックか) を判定するために覚えておく
                                stream_aliases.insert(stream_id, header.track_alias);
                            }
                            // 受信 uni stream の SUBGROUP_HEADER を Session が拒否した
                            // (stream が未登録・header の重複・fetch stream への header など
                            // プロトコル違反)。セッションは閉じずにこの stream を読み捨てる。
                            // 受信を打ち切って読み取りタスクに受信方向へ STOP_SENDING を
                            // 送らせるには、そのタスクへ指示を渡す経路が必要であり、
                            // 現状は peer の終端まで読み切る。Session へ受信停止を通知する
                            // API は `Session::send_data_stream_stop_sending` である
                            // (自側が開いた stream に peer から届いた STOP_SENDING を通知する
                            // `recv_data_stream_stop_sending` は受信 stream の id では必ず失敗する)
                            Err(e) => {
                                tracing::warn!(
                                    "MOQT: SUBGROUP_HEADER rejected (track_alias={}): {e:?}",
                                    header.track_alias,
                                );
                            }
                        }
                    }
                    DataMessage::Object {
                        stream_id,
                        object,
                        payload_length,
                        payload_ok,
                        latency_ns,
                    } => {
                        match session.recv_subgroup_object(stream_id, &object) {
                            Ok(acceptance) => {
                                if matches!(acceptance, TrackDataAcceptance::Accepted) {
                                    let alias = stream_aliases.get(&stream_id).copied();
                                    record_received_object(
                                        &mut subscriptions,
                                        alias,
                                        payload_length,
                                        payload_ok,
                                        latency_ns,
                                        &receive_counters,
                                    );
                                }
                            }
                            Err(e) => {
                                tracing::warn!("MOQT: SUBGROUP_OBJECT rejected: {e:?}");
                            }
                        }
                    }
                    DataMessage::Closed { stream_id } => {
                        stream_aliases.remove(&stream_id);
                        let _ = session.recv_data_stream_closed(stream_id, RequestStreamEnd::Fin);
                    }
                    DataMessage::Reset { stream_id, error_code } => {
                        stream_aliases.remove(&stream_id);
                        // RESET_STREAM_AT の reliable size は受信済みバイト数で代用せず、
                        // エラーコードだけを Session へ伝える。
                        let _ = session.recv_data_stream_closed(stream_id, RequestStreamEnd::Reset {
                            error_code: Some(error_code), reliable_size: None,
                        });
                    }
                    DataMessage::Failed { stream_id, reason } => {
                        tracing::warn!("MOQT: data stream read failed: stream_id={stream_id:?} {reason}");
                        stream_aliases.remove(&stream_id);
                        let _ = session.recv_data_stream_closed(stream_id, RequestStreamEnd::Fin);
                    }
                }
            }
            accepted = recv_acceptor.accept_receive_stream() => {
                match accepted {
                    Ok(Some(stream)) => {
                        // 購読しているトラックの object は uni data stream で届く
                        let tx = data_tx.clone();
                        let reader_token = token.child_token();
                        let verify_payload = config.verify_payload;
                        tokio::spawn(async move {
                            run_data_reader(stream, tx, reader_token, verify_payload).await;
                        });
                    }
                    Ok(None) => break,
                    Err(e) => return Err(ErrorMessage::new(format!("uni stream の受信に失敗しました: {e}")).into()),
                }
            }
            accepted = bidi_acceptor.accept_bidirectional_stream() => {
                match accepted {
                    Ok(Some(stream)) => {
                        // peer 起点の request (TRACK_STATUS / SUBSCRIBE 等) は扱わない
                        drop(stream);
                    }
                    Ok(None) => break,
                    Err(e) => return Err(ErrorMessage::new(format!("bidi stream の受信に失敗しました: {e}")).into()),
                }
            }
            maybe_datagrams = datagram_receive.recv() => {
                // 受信を終えた場合は `None` が返り、以降この分岐は起きない
                if let Some(datagrams) = maybe_datagrams {
                    for datagram in datagrams {
                        handle_received_datagram(
                            &mut session,
                            &mut subscriptions,
                            &receive_counters,
                            config.verify_payload,
                            &datagram,
                        )?;
                    }
                }
            }
            _ = progress_timer.tick() => {
                let sent: u64 = publishers.iter().map(|p| p.sent_objects).sum();
                let accepted_count = publishers.iter().filter(|p| p.accepted).count();
                let received: u64 = subscriptions.iter().map(|s| s.received_objects).sum();
                let subscribe_accepted = subscriptions.iter().filter(|s| s.accepted).count();
                tracing::info!(
                    "MOQT progress: publish={}/{} sent-objects={} forwarding={} subscribe={}/{} received-objects={}",
                    accepted_count,
                    publishers.len(),
                    sent,
                    publishers.iter().filter(|p| p.forward).count(),
                    subscribe_accepted,
                    subscriptions.len(),
                    received,
                );
            }
        }

        // GOAWAY を観測していた場合は、PUBLISH / SUBSCRIBE の初期 request を送る前に移行する。
        // draft-ietf-moq-transport-23 §9.2 (GOAWAY): GOAWAY 受信後に新規 request を開始するのは
        // SHOULD NOT であり、moqt-rs も send_publish / send_subscribe を PeerGoawayReceived で
        // 拒否する。ここで抜けないとセッションエラーとして終了してしまう
        if should_migrate(
            state.goaway.is_some(),
            config.migrate_on_goaway,
            token.is_cancelled(),
        ) {
            break;
        }

        // Session が要求した data stream の reset は publisher が stream を所有しているため
        // ここで実行する (同時に複数届くことがあるため全件処理する)
        for (stream_id, error_code) in state.reset_data_streams.drain(..) {
            for publisher in publishers.iter_mut() {
                publisher
                    .reset_stream(&mut session, stream_id, error_code)
                    .await;
            }
        }

        // セッション確立を観測したら全トラックの PUBLISH を開始する
        if state.established {
            let mut published = false;
            for publisher in publishers.iter_mut() {
                if publisher.request_id.is_some() {
                    continue;
                }
                // PUBLISH の応答が返らないままセッションが Established で残らないよう、
                // 制御メッセージの応答待ちタイムアウトを設定する
                session.set_control_message_timeout_ms(Some(PUBLISH_ACCEPT_TIMEOUT_MS));
                let request_id = session
                    .send_publish(
                        TrackNamespace::new(vec![config.namespace.as_bytes().to_vec()]).map_err(
                            |e| ErrorMessage::new(format!("Track Namespace が不正です: {e:?}")),
                        )?,
                        publisher.config.name.as_bytes().to_vec(),
                        publisher.track_alias,
                        MessageParameters::new(),
                        TrackProperties::new(),
                    )
                    .map_err(|e| {
                        ErrorMessage::new(format!("PUBLISH の送信に失敗しました: {e:?}"))
                    })?;
                publisher.request_id = Some(request_id);
                publisher.accepted = false;
                published = true;
            }
            if published {
                drain_events(
                    &mut session,
                    &mut state,
                    Some(&mut publishers),
                    Some(&mut subscriptions),
                    &request_tx,
                    token,
                )
                .await?;

                // PUBLISH の送信中に GOAWAY を観測した場合は SUBSCRIBE を送らずに移行する
                if should_migrate(
                    state.goaway.is_some(),
                    config.migrate_on_goaway,
                    token.is_cancelled(),
                ) {
                    break;
                }
            }

            // relay が publisher を登録する前に SUBSCRIBE を受けると REQUEST_ERROR
            // (publisher なし) で拒否されるため、全 PUBLISH の受理を待ってから
            // SUBSCRIBE を送る。無応答は制御メッセージのタイムアウト (10 秒) が
            // セッションエラーとして検出するため、ここで待ち続けることはない
            let publishers_ready = publishers_ready_for_subscribe(&publishers);
            if !publishers_ready && !subscriptions.is_empty() && !logged_publish_wait {
                tracing::info!("MOQT waiting for publish acceptance before sending SUBSCRIBE");
                logged_publish_wait = true;
            }

            // 購読するトラックの SUBSCRIBE を送る
            if publishers_ready {
                let mut subscribed = false;
                for subscription in subscriptions.iter_mut() {
                    if subscription.request_id.is_some() {
                        continue;
                    }
                    // SUBSCRIBE_OK が返らないままセッションが残らないよう、応答待ちタイムアウトを
                    // 設定する (PUBLISH と同じ扱い)
                    session.set_control_message_timeout_ms(Some(PUBLISH_ACCEPT_TIMEOUT_MS));
                    let request_id = session
                        .send_subscribe(
                            TrackNamespace::new(vec![config.namespace.as_bytes().to_vec()])
                                .map_err(|e| {
                                    ErrorMessage::new(format!("Track Namespace が不正です: {e:?}"))
                                })?,
                            subscription.name.as_bytes().to_vec(),
                            MessageParameters::new(),
                        )
                        .map_err(|e| {
                            ErrorMessage::new(format!("SUBSCRIBE の送信に失敗しました: {e:?}"))
                        })?;
                    tracing::info!(
                        "MOQT subscribe sent: track={} request_id={}",
                        subscription.name,
                        request_id,
                    );
                    subscription.request_id = Some(request_id);
                    subscription.accepted = false;
                    subscribed = true;
                }
                if subscribed {
                    drain_events(
                        &mut session,
                        &mut state,
                        Some(&mut publishers),
                        Some(&mut subscriptions),
                        &request_tx,
                        token,
                    )
                    .await?;
                }
            }
        }

        // peer の GOAWAY を受信したら、旧セッションを閉じて新セッションへ移行する。
        // 移行しない設定の場合は従来どおり peer がセッションを閉じるまで publish を続ける
        // (draft-ietf-moq-transport-23 §6.6.1 (Graceful Session Migration): GOAWAY は
        // クライアントに新セッションの確立を促す合図である)。
        // token キャンセル時は移行しない (呼び出し側が終了する) ため条件に含める
        if should_migrate(
            state.goaway.is_some(),
            config.migrate_on_goaway,
            token.is_cancelled(),
        ) {
            break;
        }

        if let Some(reason) = state.closed_reason.take() {
            return Err(
                ErrorMessage::new(format!("MOQT セッションが閉じられました: {reason}")).into(),
            );
        }
    }

    // 終了処理: 送信結果を先に記録してから、FIN で開いている stream を閉じ GOAWAY を送る
    let sent_total: u64 = publishers.iter().map(|p| p.sent_objects).sum();
    let accepted_count = publishers.iter().filter(|p| p.accepted).count();
    let received_total: u64 = subscriptions.iter().map(|s| s.received_objects).sum();
    let received_bytes: u64 = subscriptions.iter().map(|s| s.received_bytes).sum();
    let mismatched: u64 = subscriptions.iter().map(|s| s.mismatched_payloads).sum();
    tracing::info!(
        "MOQT finished: publish={}/{} sent-objects={} forwarding={} subscribe={}/{} received-objects={} received-bytes={} payload-mismatches={}",
        accepted_count,
        publishers.len(),
        sent_total,
        publishers.iter().filter(|p| p.forward).count(),
        subscriptions.iter().filter(|s| s.accepted).count(),
        subscriptions.len(),
        received_total,
        received_bytes,
        mismatched,
    );
    if let Some((count, p50, p95, p99, max)) = latency_summary(&subscriptions) {
        tracing::info!(
            "MOQT latency: count={} p50_us={} p95_us={} p99_us={} max_us={}",
            count,
            p50,
            p95,
            p99,
            max,
        );
    }
    record_session_summaries(config, &subscriptions, &receive_counters);
    for publisher in publishers.iter_mut() {
        publisher.close_stream(&mut session).await;
    }
    let _ = session.send_goaway(Vec::new(), 0);
    let _ = drain_events(
        &mut session,
        &mut state,
        Some(&mut publishers),
        Some(&mut subscriptions),
        &request_tx,
        token,
    )
    .await;
    session.close(0x0, "zakuro-moq client closed");
    let _ = drain_events(
        &mut session,
        &mut state,
        Some(&mut publishers),
        Some(&mut subscriptions),
        &request_tx,
        token,
    )
    .await;

    // GOAWAY を受信して移行する設定の場合だけ、移行先を呼び出し側へ返す。
    // 移行しない場合は従来どおり Closed として返し、リトライ経路に任せる
    let end = match state.goaway {
        Some(goaway) if config.migrate_on_goaway && !token.is_cancelled() => SessionEnd::Migrated {
            new_session_uri: goaway.new_session_uri,
            timeout_ms: goaway.timeout_ms,
        },
        _ => SessionEnd::Closed,
    };
    Ok(end)
}

/// request stream の受信方向を読み続けるタスク
///
/// デコードしたメッセージをチャネルでメインタスクへ渡す。チャネルが閉じた場合
/// (セッション終了) は読み込みを止める。
async fn run_request_reader(
    request_id: u64,
    mut stream: MoqRecvStream,
    tx: mpsc::Sender<RequestMessage>,
    token: CancellationToken,
) {
    let mut decoder = MessageDecoder::new(DEFAULT_MAX_CONTROL_MESSAGE_SIZE);
    let mut buf = vec![0u8; READ_BUFFER_SIZE];
    loop {
        let read = tokio::select! {
            biased;
            _ = token.cancelled() => return,
            read = stream.read(&mut buf) => read,
        };
        match read {
            Ok(0) => {
                let _ = tx
                    .send(RequestMessage::Closed {
                        request_id,
                        end: RequestStreamEnd::Fin,
                    })
                    .await;
                return;
            }
            Ok(size) => {
                decoder.push(&buf[..size]);
                loop {
                    match decoder.try_decode_message() {
                        Ok(Some(message)) => {
                            if tx
                                .send(RequestMessage::Message {
                                    request_id,
                                    message,
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!(
                                "MOQT: request message decode failed: request_id={} error={:?}",
                                request_id,
                                e,
                            );
                            return;
                        }
                    }
                }
            }
            Err(e) => {
                // セッション終了 (token キャンセル) に伴う接続断はストリームの異常では
                // ない。select! のキャンセル分岐と読み込みエラーの競合でここに来る
                if token.is_cancelled() {
                    return;
                }
                if let Some(error_code) = stream_reset_code(&e) {
                    let _ = tx
                        .send(RequestMessage::Closed {
                            request_id,
                            end: RequestStreamEnd::Reset {
                                error_code: Some(error_code),
                                reliable_size: None,
                            },
                        })
                        .await;
                    return;
                }
                tracing::warn!(
                    "MOQT: request stream read failed: request_id={} error={}",
                    request_id,
                    e,
                );
                return;
            }
        }
    }
}

/// 仮想クライアントをまたいで集計する受信カウンタ
#[derive(Clone, Default)]
pub(crate) struct ReceiveCounters {
    /// 受信した object 数
    pub(crate) objects: Arc<AtomicU64>,
    /// 受信した payload の合計バイト数
    pub(crate) bytes: Arc<AtomicU64>,
    /// payload のパターン検査に失敗した数
    pub(crate) mismatched_payloads: Arc<AtomicU64>,
    /// Ake writer へ集計行を送るハンドル
    ake_client: Option<crate::ake_output::AkeClient>,
}

impl ReceiveCounters {
    /// カウンタを作る
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 受信した object を記録する
    fn record(&self, payload_length: u64, payload_ok: bool) {
        self.objects.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(payload_length, Ordering::Relaxed);
        if !payload_ok {
            self.mismatched_payloads.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 現在の集計値を返す
    pub(crate) fn snapshot(&self) -> (u64, u64, u64) {
        (
            self.objects.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
            self.mismatched_payloads.load(Ordering::Relaxed),
        )
    }

    /// Ake writer のハンドルを設定する
    pub(crate) fn set_ake_client(&mut self, client: crate::ake_output::AkeClient) {
        self.ake_client = Some(client);
    }

    /// セッションの購読集計を Ake writer へ送る
    pub(crate) fn record_session_summary(&self, summary: crate::ake_output::SessionSummary) {
        if let Some(client) = &self.ake_client {
            client.try_send(summary);
        }
    }
}

/// 受信した object を購読状態へ記録する
///
/// Track Alias が購読に対応しない場合 (購読を終了した直後など) はグローバルな
/// カウンタだけを進める。
fn record_received_object(
    subscriptions: &mut [SubscriptionState],
    track_alias: Option<u64>,
    payload_length: u64,
    payload_ok: bool,
    latency_ns: Option<u64>,
    counters: &ReceiveCounters,
) {
    if let Some(alias) = track_alias
        && let Some(subscription) = subscriptions
            .iter_mut()
            .find(|s| s.track_alias == Some(alias))
    {
        subscription.received_objects += 1;
        subscription.received_bytes += payload_length;
        if !payload_ok {
            subscription.mismatched_payloads += 1;
        }
        if let Some(latency) = latency_ns
            && subscription.latencies.len() < MAX_LATENCY_SAMPLES
        {
            subscription.latencies.push(latency);
        }
    }
    counters.record(payload_length, payload_ok);
}

/// datagram 受信の状態
///
/// 受信を終えた後も `select!` の分岐が空回りしないよう、受け口が無くなったら永久に待つ
/// future を返す。
struct DatagramReceiveState {
    /// datagram の受け口 (受信を終えたら `None`)
    receiver: Option<MoqDatagramReceiver>,
}

impl DatagramReceiveState {
    /// datagram を 1 件以上受け取り、到着済みの分をまとめて返す
    ///
    /// 受信を終えた場合は `None` を返し、以降は永久に待つ。
    async fn recv(&mut self) -> Option<Vec<Vec<u8>>> {
        if self.receiver.is_none() {
            return std::future::pending().await;
        }
        let result = self
            .receiver
            .as_mut()
            .expect("logical invariant: datagram receiver exists while it is polled")
            .recv_datagrams()
            .await;
        match result {
            Ok(Some(datagrams)) => Some(datagrams),
            Ok(None) => {
                self.receiver = None;
                None
            }
            Err(e) => {
                // datagram の受信だけを止める。接続の終了は制御ストリームや data stream の
                // 読み込みでも観測されるため、セッションをここで終わらせない
                tracing::warn!("MOQT: datagram receive failed: {e}");
                self.receiver = None;
                None
            }
        }
    }
}

/// 受信した datagram を Session に渡し、object なら購読状態と統計へ記録する
///
/// # Errors
///
/// 受信した datagram が MOQT の規則に反する場合はエラーになる (セッションを閉じる)。
fn handle_received_datagram(
    session: &mut Session,
    subscriptions: &mut [SubscriptionState],
    counters: &ReceiveCounters,
    verify_payload: bool,
    raw: &[u8],
) -> Result<()> {
    let acceptance = session
        .recv_datagram(raw)
        .map_err(|e| ErrorMessage::new(format!("受信 datagram の受理に失敗しました: {e:?}")))?;
    let DatagramAcceptance::Object(acceptance) = acceptance else {
        return Ok(());
    };
    // 未知の Track Alias・フィルタ不通過など、購読に紐づかない object は捨てる
    if !matches!(acceptance, TrackDataAcceptance::Accepted) {
        return Ok(());
    }

    // payload の長さと内容を検査するために、受理済みの datagram をもう一度デコードする
    // (`Session::recv_datagram` は受理結果だけを返すため)
    let (datagram, consumed) = ObjectDatagram::decode(raw).map_err(|e| {
        ErrorMessage::new(format!(
            "受理済み datagram の再デコードに失敗しました: {e:?}"
        ))
    })?;
    let payload = &raw[consumed..];
    let (payload_ok, latency_ns) = if verify_payload {
        (
            latency_payload_ok(payload),
            latency_ns_from_payload(payload),
        )
    } else {
        (true, None)
    };
    record_received_object(
        subscriptions,
        Some(datagram.track_alias),
        payload.len() as u64,
        payload_ok,
        latency_ns,
        counters,
    );
    Ok(())
}

/// peer の STOP_SENDING / reset に由来するエラーのアプリケーションエラーコードを返す
///
/// QUIC 直接接続と WebTransport の経路は受信したコードを
/// [`StreamReset`](super::StreamReset) として `io::Error` に載せる。QMux は
/// 公開 API からコードを観測できないため `None` になる。
fn stream_reset_code(error: &std::io::Error) -> Option<u64> {
    error
        .get_ref()
        .and_then(|error| error.downcast_ref::<super::StreamReset>())
        .map(|reset| reset.0)
}

/// reset のエラーコードを失わずに data stream の読み込みエラーを通知する
fn data_read_error(stream_id: DataStreamId, error: &std::io::Error) -> DataMessage {
    match stream_reset_code(error) {
        Some(error_code) => DataMessage::Reset {
            stream_id,
            error_code,
        },
        None => DataMessage::Failed {
            stream_id,
            reason: format!("読み込みに失敗しました: {error}"),
        },
    }
}

/// uni data stream を読み、デコードした内容をメインタスクへ送るタスク
///
/// `Session` は `&mut self` を要求するため複数 stream を同時に扱えない。デコードだけを
/// このタスクで行い、`Session` への通知はメインタスクが行う。
async fn run_data_reader(
    mut stream: MoqRecvStream,
    tx: mpsc::Sender<DataMessage>,
    token: CancellationToken,
    verify_payload: bool,
) {
    let stream_id = DataStreamId(stream.id());
    let mut buf = vec![0u8; READ_BUFFER_SIZE];

    // 先頭の stream type varint を読む。読み込んだバイトは SubgroupStreamDecoder にも
    // そのまま渡す必要があるため、生バイトを蓄積しておく
    let mut raw: Vec<u8> = Vec::new();
    let mut type_decoder = MessageDecoder::new(DEFAULT_MAX_CONTROL_MESSAGE_SIZE);
    let stream_type = loop {
        match type_decoder.try_decode_varint() {
            Ok(Some(stream_type)) => break stream_type,
            Ok(None) => {}
            Err(e) => {
                let _ = tx
                    .send(DataMessage::Failed {
                        stream_id,
                        reason: format!("stream type のデコードに失敗しました: {e:?}"),
                    })
                    .await;
                return;
            }
        }
        match read_chunk(&mut stream, &mut buf, &token).await {
            Ok(Some(size)) => {
                raw.extend_from_slice(&buf[..size]);
                type_decoder.push(&buf[..size]);
            }
            Ok(None) => {
                let _ = tx.send(DataMessage::Closed { stream_id }).await;
                return;
            }
            Err(e) => {
                let _ = tx.send(data_read_error(stream_id, &e)).await;
                return;
            }
        }
    };
    if tx
        .send(DataMessage::StreamType {
            stream_id,
            stream_type,
        })
        .await
        .is_err()
    {
        return;
    }

    let mut decoder = SubgroupStreamDecoder::new();
    decoder.push(&raw);
    raw.clear();

    // SUBGROUP_HEADER をデコードする
    let header = loop {
        match decoder.try_decode_header() {
            Ok(Some(header)) => break header,
            Ok(None) => {}
            Err(e) => {
                let _ = tx
                    .send(DataMessage::Failed {
                        stream_id,
                        reason: format!("SUBGROUP_HEADER のデコードに失敗しました: {e:?}"),
                    })
                    .await;
                return;
            }
        }
        match read_chunk(&mut stream, &mut buf, &token).await {
            Ok(Some(size)) => decoder.push(&buf[..size]),
            Ok(None) => {
                let _ = tx.send(DataMessage::Closed { stream_id }).await;
                return;
            }
            Err(e) => {
                let _ = tx.send(data_read_error(stream_id, &e)).await;
                return;
            }
        }
    };
    if tx
        .send(DataMessage::Header {
            stream_id,
            header: Box::new(header),
        })
        .await
        .is_err()
    {
        return;
    }

    // SUBGROUP_OBJECT を順にデコードする
    loop {
        let object = match decoder.try_decode_object() {
            Ok(Some(object)) => object,
            Ok(None) => match read_chunk(&mut stream, &mut buf, &token).await {
                Ok(Some(size)) => {
                    decoder.push(&buf[..size]);
                    continue;
                }
                Ok(None) => {
                    let _ = tx.send(DataMessage::Closed { stream_id }).await;
                    return;
                }
                Err(e) => {
                    let _ = tx.send(data_read_error(stream_id, &e)).await;
                    return;
                }
            },
            Err(e) => {
                let _ = tx
                    .send(DataMessage::Failed {
                        stream_id,
                        reason: format!("SUBGROUP_OBJECT のデコードに失敗しました: {e:?}"),
                    })
                    .await;
                return;
            }
        };

        // payload を読み出す (データが揃うまで読み込みを続ける)
        let payload = loop {
            if let Some(payload) = decoder.try_read_payload() {
                break payload;
            }
            match read_chunk(&mut stream, &mut buf, &token).await {
                Ok(Some(size)) => decoder.push(&buf[..size]),
                Ok(None) => {
                    let _ = tx.send(DataMessage::Closed { stream_id }).await;
                    return;
                }
                Err(e) => {
                    let _ = tx.send(data_read_error(stream_id, &e)).await;
                    return;
                }
            }
        };

        let payload_length = payload.len() as u64;
        // zakuro-moq の publisher は payload を `位置 % 251` のパターンで埋める。
        // 検査するのは `--verify-payload` 指定時だけにする (実メディアを配信する relay に
        // 接続したときに誤検知しないため)
        let (payload_ok, latency_ns) = if verify_payload {
            (
                latency_payload_ok(&payload),
                latency_ns_from_payload(&payload),
            )
        } else {
            (true, None)
        };
        if tx
            .send(DataMessage::Object {
                stream_id,
                object: Box::new(object),
                payload_length,
                payload_ok,
                latency_ns,
            })
            .await
            .is_err()
        {
            return;
        }
    }
}

/// 受信 payload が指定位置から zakuro-moq の publisher のパターン (`位置 % 251`) と
/// 一致するか
fn payload_matches_pattern_from(payload: &[u8], offset: usize) -> bool {
    payload
        .iter()
        .enumerate()
        .skip(offset)
        .all(|(i, byte)| *byte == (i % 251) as u8)
}

/// 遅延計測用 payload のパターンを検査する
///
/// 先頭 8 バイトは送信時刻であり、パターン検査の対象外にする。
fn latency_payload_ok(payload: &[u8]) -> bool {
    payload.len() >= LATENCY_TIMESTAMP_LEN
        && payload_matches_pattern_from(payload, LATENCY_TIMESTAMP_LEN)
}

/// payload 先頭の送信時刻と現在時刻の差を返す
fn latency_ns_from_payload(payload: &[u8]) -> Option<u64> {
    let timestamp = payload.get(..LATENCY_TIMESTAMP_LEN)?;
    let sent_ns = u64::from_be_bytes(timestamp.try_into().ok()?);
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    Some(now_ns.saturating_sub(sent_ns))
}

/// subscription の遅延サンプルから percentile (マイクロ秒) を求める
fn latency_summary(subscriptions: &[SubscriptionState]) -> Option<(usize, u64, u64, u64, u64)> {
    let mut samples = Vec::new();
    for subscription in subscriptions {
        samples.extend_from_slice(&subscription.latencies);
    }
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    let last = samples.len() - 1;
    let at = |percent: usize| samples[last * percent / 100] / 1_000;
    Some((samples.len(), at(50), at(95), at(99), samples[last] / 1_000))
}

/// 現在の購読集計を Ake writer へ送る
fn record_session_summaries(
    config: &SessionConfig<'_>,
    subscriptions: &[SubscriptionState],
    counters: &ReceiveCounters,
) {
    for subscription in subscriptions {
        let (count, p50, p95, p99, max) =
            latency_summary(std::slice::from_ref(subscription)).unwrap_or((0, 0, 0, 0, 0));
        counters.record_session_summary(crate::ake_output::SessionSummary {
            instance_id: config.instance_id,
            vc_id: config.vc_id,
            track: subscription.name.clone(),
            received_objects: subscription.received_objects,
            received_bytes: subscription.received_bytes,
            payload_mismatches: subscription.mismatched_payloads,
            latency_count: count as u64,
            latency_p50_us: p50,
            latency_p95_us: p95,
            latency_p99_us: p99,
            latency_max_us: max,
            recorded_at: SystemTime::now(),
        });
    }
}

/// stream から 1 チャンク読む (キャンセル時は `Ok(None)`)
async fn read_chunk(
    stream: &mut MoqRecvStream,
    buf: &mut [u8],
    token: &CancellationToken,
) -> std::io::Result<Option<usize>> {
    let size = match tokio::select! {
        biased;
        _ = token.cancelled() => return Ok(None),
        read = stream.read(buf) => read,
    } {
        Ok(size) => size,
        // セッション終了 (token キャンセル) に伴う接続断は異常ではない。select! の
        // キャンセル分岐と読み込みエラーの競合でここに来ることがある
        Err(_) if token.is_cancelled() => return Ok(None),
        Err(error) => return Err(error),
    };
    if size == 0 {
        return Ok(None);
    }
    Ok(Some(size))
}

/// `Option<Instant>` まで待つ future
///
/// `None` のときは完了しない (`pending`)。tokio の select! の分岐に置くことで、
/// 「送信予定が無いときは発火しない」を分岐の追加なしに表現できる。
async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// SETUP メッセージを取り出す
fn take_setup_message(session: &mut Session) -> Result<ControlMessage> {
    match session.poll_event() {
        Some(SessionEvent::SendControl(message)) => Ok(message),
        _ => Err(ErrorMessage::new("MOQT セッションが SETUP を生成しませんでした").into()),
    }
}

/// SETUP Options を構築する
///
/// draft-ietf-moq-transport-23 §9.1.1 (AUTHORITY) / §9.1.2 (PATH) は WebTransport での送信を
/// MUST NOT としている。WebTransport では CONNECT で渡し、QUIC と QMux では SETUP に載せる。
fn build_setup_options(config: &SessionConfig<'_>, transport: Transport) -> SetupOptions {
    let mut options = SetupOptions::new();
    if transport != Transport::WebTransport {
        options.push(SetupOption {
            option_type: SETUP_OPTION_PATH,
            value: SetupOptionValue::Bytes(config.path.as_bytes().to_vec()),
        });
        options.push(SetupOption {
            option_type: SETUP_OPTION_AUTHORITY,
            value: SetupOptionValue::Bytes(config.authority.as_bytes().to_vec()),
        });
    }
    options.push(SetupOption {
        option_type: SETUP_OPTION_MOQT_IMPLEMENTATION,
        value: SetupOptionValue::Bytes(MOQT_IMPLEMENTATION_NAME.to_vec()),
    });
    options
}

/// object に載せる LOC プロパティを構築する
///
/// draft-ietf-moq-loc-04 §2.3.1 (Timestamp) / §2.3.2 (Timescale)。payload は実メディアでは
/// ないが、media track として扱えるよう時刻情報を付ける。
fn build_loc_properties(sent_objects: u64, object_rate: f64) -> LocProperties {
    let timestamp = (sent_objects as f64 / object_rate * LOC_TIMESCALE as f64) as u64;
    let mut properties = LocProperties::new();
    properties.push(LocProperty {
        prop_id: PROP_TIMESCALE,
        value: LocPropertyValue::VarInt(LOC_TIMESCALE),
    });
    properties.push(LocProperty {
        prop_id: PROP_TIMESTAMP,
        value: LocPropertyValue::VarInt(timestamp),
    });
    properties
}

/// peer の制御ストリームを受け取り、その stream type と読み込み用デコーダを返す
///
/// peer が最初に開く uni stream が制御ストリームであるとは限らないため、制御ストリーム
/// (stream type `SETUP_STREAM_TYPE`) が現れるまで受け取りを続ける。デコーダは stream ごとに
/// 新しく作る (`MessageDecoder` は varint の後ろに読んだバイトを内部に保持するため、
/// stream 間で共有すると前の stream の残骸を次の stream type として誤って解釈する)。
///
/// 制御ストリームの先頭 varint は SETUP メッセージの Type (0x2F00) が stream type を兼ねる
/// (draft-ietf-moq-transport-23 §6.4.1 (Unidirectional Streams) / §9.1 (SETUP))。そのため
/// 先頭 varint は消費せずに peek するだけにし、続く `recv_control_messages` に同じ varint を
/// SETUP の Type として読ませる。
async fn accept_control_stream(
    acceptor: &mut MoqRecvAcceptor,
    token: &CancellationToken,
) -> Result<(MoqRecvStream, u64, MessageDecoder)> {
    loop {
        let mut stream = tokio::select! {
            biased;
            _ = token.cancelled() => {
                return Err(ErrorMessage::new("制御ストリームの受信前にキャンセルされました").into());
            }
            accepted = acceptor.accept_receive_stream() => {
                match accepted {
                    Ok(Some(stream)) => stream,
                    Ok(None) => {
                        return Err(ErrorMessage::new("制御ストリームを受信する前に接続が閉じられました").into());
                    }
                    Err(e) => {
                        return Err(ErrorMessage::new(format!("uni stream の受信に失敗しました: {e}")).into());
                    }
                }
            }
        };

        let mut decoder = MessageDecoder::new(DEFAULT_MAX_CONTROL_MESSAGE_SIZE);
        let stream_type = peek_stream_type(&mut stream, &mut decoder).await?;
        tracing::info!("MOQT peer uni stream opened: stream_type={stream_type:#x}");
        if stream_type == shiguredo_moqt::stream::SETUP_STREAM_TYPE {
            return Ok((stream, stream_type, decoder));
        }
        // 制御ストリーム以外の uni stream (padding 等) は publisher 専用クライアントでは
        // 扱わないため閉じる
        drop(stream);
    }
}

/// uni stream の先頭の stream type varint を、デコーダのバッファを消費せずに読む
///
/// 制御ストリームでは先頭 varint が SETUP メッセージの Type を兼ねるため、消費すると
/// 続く `recv_control_messages` が SETUP をデコードできなくなる。したがって
/// `try_peek_varint` で値を得るだけにし、デコーダには varint を残す。
async fn peek_stream_type(stream: &mut MoqRecvStream, decoder: &mut MessageDecoder) -> Result<u64> {
    let mut buf = [0u8; 64];
    for _ in 0..MAX_STREAM_TYPE_READS {
        if let Some(stream_type) = peek_control_stream_type(decoder)? {
            return Ok(stream_type);
        }
        let size = stream
            .read(&mut buf)
            .await
            .map_err(|e| ErrorMessage::new(format!("stream type の読み込みに失敗しました: {e}")))?;
        if size == 0 {
            return Err(ErrorMessage::new("stream type を読む前に stream が閉じられました").into());
        }
        decoder.push(&buf[..size]);
    }
    Err(ErrorMessage::new("stream type の varint が 8 バイトを超えました").into())
}

/// デコーダのバッファ先頭から制御ストリームの stream type を、消費せずに読む
///
/// 制御ストリームの先頭 varint は SETUP メッセージの Type (0x2F00) であるため、
/// この値は `MessageDecoder::try_decode_message` が SETUP の Type として改めて読む。
/// バッファを消費すると SETUP を 1 通としてデコードできなくなる。
fn peek_control_stream_type(decoder: &MessageDecoder) -> Result<Option<u64>> {
    decoder.try_peek_varint().map_err(|e| {
        ErrorMessage::new(format!("stream type のデコードに失敗しました: {e:?}")).into()
    })
}

/// 制御ストリームから読めたメッセージをすべて `Session` へ渡す
fn recv_control_messages(session: &mut Session, decoder: &mut MessageDecoder) -> Result<()> {
    loop {
        match decoder.try_decode_message().map_err(|e| {
            ErrorMessage::new(format!("制御メッセージのデコードに失敗しました: {e:?}"))
        })? {
            Some(message) => {
                session.recv_control(message).map_err(|e| {
                    ErrorMessage::new(format!("制御メッセージの受理に失敗しました: {e:?}"))
                })?;
            }
            None => return Ok(()),
        }
    }
}

/// `Session` のイベントを処理し、ワイヤへの書き込みと状態更新を行う
///
/// `publishers` を渡した場合、PUBLISH の受理を該当トラックへ反映する。
/// `SendRequest` で開いた request stream の受信方向は、その場で読みタスクへ渡す。
async fn drain_events(
    session: &mut Session,
    state: &mut SessionState,
    mut publishers: Option<&mut Vec<Publisher>>,
    mut subscriptions: Option<&mut Vec<SubscriptionState>>,
    request_tx: &mpsc::Sender<RequestMessage>,
    token: &CancellationToken,
) -> Result<()> {
    while let Some(event) = session.poll_event() {
        match event {
            SessionEvent::SendControl(message) => {
                // SETUP は初期化時に送り終えているため、ここへ来るのは GOAWAY である。
                // 制御ストリームの先頭 varint は SETUP の Type (0x2F00) が stream type を兼ねて
                // SETUP 送信時に 1 回だけ書かれているため、続く GOAWAY には stream type を
                // 前置せず、メッセージ本体だけを書く
                // (draft-ietf-moq-transport-23 §6.4.1 (Unidirectional Streams))。
                // ここで前置すると stream type がワイヤに 2 回現れる
                // (draft-ietf-moq-transport-23 §9.2 (GOAWAY): GOAWAY は control stream 上で送る)
                let bytes = message
                    .encode(session.peer_control_message_size_limit().bytes())
                    .map_err(|e| {
                        ErrorMessage::new(format!(
                            "制御メッセージのエンコードに失敗しました: {e:?}"
                        ))
                    })?;
                state.control_send.write_all(&bytes).await.map_err(|e| {
                    ErrorMessage::new(format!("制御メッセージの送信に失敗しました: {e}"))
                })?;
            }
            SessionEvent::SendRequest {
                request_id,
                message,
            } => {
                let (recv, mut send) = state
                    .connection_handle
                    .open_bidirectional_stream()
                    .await
                    .map_err(|e| {
                        ErrorMessage::new(format!("request stream の open に失敗しました: {e}"))
                    })?;
                let bytes = message
                    .encode(session.peer_control_message_size_limit().bytes())
                    .map_err(|e| {
                        ErrorMessage::new(format!(
                            "request メッセージのエンコードに失敗しました: {e:?}"
                        ))
                    })?;
                let tx = request_tx.clone();
                let reader_token = token.child_token();
                match send.write_all(&bytes).await {
                    Ok(()) => {
                        state.request_sends.insert(request_id, send);
                        // 受信方向はストリームごとのタスクで読む
                        tokio::spawn(async move {
                            run_request_reader(request_id, recv, tx, reader_token).await;
                        });
                    }
                    Err(e) => {
                        if let Some(error_code) = stream_reset_code(&e) {
                            // peer が STOP_SENDING で送信方向を停止した。request の終端は
                            // 受信方向のタスクが Session へ伝えるため、セッションは落とさない。
                            // send を drop すると接続層が reset を送って送信方向を閉じる。
                            // 受信方向は peer の終端 (FIN / reset) を観測するため読み続ける
                            tracing::warn!(
                                "MOQT: request stream write was stopped by the peer: request_id={request_id} error_code={error_code:#x}"
                            );
                            tokio::spawn(async move {
                                run_request_reader(request_id, recv, tx, reader_token).await;
                            });
                        } else {
                            return Err(ErrorMessage::new(format!(
                                "request メッセージの送信に失敗しました: {e}"
                            ))
                            .into());
                        }
                    }
                }
            }
            SessionEvent::SendOnStream {
                request_id,
                message,
                fin,
            } => {
                let write_result = {
                    let Some(send) = state.request_sends.get_mut(&request_id) else {
                        tracing::warn!(
                            "MOQT: no request stream for request_id={request_id} (message is dropped)",
                        );
                        continue;
                    };
                    let bytes = message
                        .encode(session.peer_control_message_size_limit().bytes())
                        .map_err(|e| {
                            ErrorMessage::new(format!(
                                "request メッセージのエンコードに失敗しました: {e:?}"
                            ))
                        })?;
                    let result = send.write_all(&bytes).await;
                    if result.is_ok() && fin {
                        let _ = send.finish().await;
                    }
                    result
                };
                if let Err(e) = write_result {
                    if let Some(error_code) = stream_reset_code(&e) {
                        // peer が STOP_SENDING で送信方向を停止した。以降この request の
                        // 送信は行わず、受信方向のタスクが peer の終端を Session へ伝える
                        tracing::warn!(
                            "MOQT: request stream write was stopped by the peer: request_id={request_id} error_code={error_code:#x}"
                        );
                        state.request_sends.remove(&request_id);
                    } else {
                        return Err(ErrorMessage::new(format!(
                            "request メッセージの送信に失敗しました: {e}"
                        ))
                        .into());
                    }
                }
            }
            SessionEvent::Established => {
                tracing::info!("MOQT session established");
                state.established = true;
                if let Some(notify) = state.established_notify.take() {
                    let _ = notify.send(());
                }
            }
            SessionEvent::RequestOkReceived {
                request_id,
                request_kind,
                ..
            } => {
                // SUBSCRIBE_OK は Track Alias が確定するため、受信した object の帰属判定に
                // 使えるよう購読状態へ記録する
                if request_kind == RequestKind::Subscribe {
                    let alias = session
                        .subscription(request_id)
                        .and_then(|subscription| subscription.track_alias);
                    if let Some(subscriptions) = subscriptions.as_deref_mut() {
                        for subscription in subscriptions.iter_mut() {
                            if subscription.request_id == Some(request_id) && !subscription.accepted
                            {
                                subscription.accepted = true;
                                subscription.track_alias = alias;
                                tracing::info!(
                                    "MOQT subscribe accepted: track={} request_id={} track_alias={:?}",
                                    subscription.name,
                                    request_id,
                                    alias,
                                );
                            }
                        }
                    }
                    continue;
                }
                if request_kind != RequestKind::Publish {
                    continue;
                }
                if let Some(publishers) = publishers.as_deref_mut() {
                    for publisher in publishers.iter_mut() {
                        if publisher.request_id == Some(request_id) && !publisher.accepted {
                            // REQUEST_UPDATE への応答でも同じ request_id で届くため、
                            // 初回の受理だけを記録する
                            publisher.on_accepted(request_id);
                            tracing::info!(
                                "MOQT publish accepted: track={} request_id={}",
                                publisher.config.name,
                                request_id,
                            );
                        }
                    }
                }
            }
            SessionEvent::RequestUpdateReceived {
                request_id,
                parameters,
            } => {
                // draft-ietf-moq-transport-23 §9.5 (REQUEST_UPDATE): 受信側は REQUEST_OK または
                // REQUEST_ERROR を 1 通返す MUST。PAUSED は request (トラック) 単位の値であるため、
                // 該当トラックだけに適用する。セッション全体で 1 つ持つと、購読者のいない
                // トラックへの PAUSED=1 で他のトラックまで止まってしまう
                // (draft-ietf-moq-transport-23 §9.19.18 (PAUSED Parameter): 0 は unpaused、
                // 1 は paused)
                if let Some(paused) = parameters.paused() {
                    tracing::info!(
                        "MOQT: REQUEST_UPDATE request_id={} paused={}",
                        request_id,
                        paused,
                    );
                    if let Some(publishers) = publishers.as_deref_mut() {
                        for publisher in publishers.iter_mut() {
                            if publisher.request_id == Some(request_id) {
                                publisher.on_forward_changed(paused == 0);
                            }
                        }
                    }
                }
                session
                    .send_request_ok(request_id, MessageParameters::new(), TrackProperties::new())
                    .map_err(|e| {
                        ErrorMessage::new(format!("REQUEST_UPDATE への応答に失敗しました: {e:?}"))
                    })?;
            }
            SessionEvent::ResetDataStream {
                stream_id,
                error_code,
                ..
            } => {
                state.reset_data_streams.push((stream_id, error_code));
            }
            SessionEvent::ResetRequestStream {
                request_id,
                error_code,
            } => {
                if let Some(send) = state.request_sends.get_mut(&request_id) {
                    let _ = send.reset(error_code).await;
                }
                tracing::warn!("MOQT: request stream was reset by peer: request_id={request_id}");
            }
            SessionEvent::FinishRequestStream { request_id } => {
                if let Some(send) = state.request_sends.get_mut(&request_id) {
                    let _ = send.finish().await;
                }
            }
            SessionEvent::StopSendingRequestStream { request_id, .. } => {
                // 自側が受け取る request stream は読みタスクが保持しているため何もしない
                tracing::warn!("MOQT: STOP_SENDING for request_id={request_id} is ignored");
            }
            SessionEvent::StopSendingDataStream {
                stream_id,
                error_code,
            } => {
                // draft-ietf-moq-transport-23 §12.2 (Session Termination Codes): open な
                // subgroup stream で object header を待って DATA_STREAM_TIMEOUT が満了すると、
                // Session はセッションを閉じずに受信方向への STOP_SENDING を指示する。
                // このイベントは `Session::set_data_stream_timeout_ms` でタイムアウトを
                // 設定したときだけ発火し、zakuro-moq は設定しないため到達しない。
                // 到達させる場合は、stream を読むタスクがこの指示を観測して受信方向へ
                // STOP_SENDING を送出する経路 (例: stream ごとの watch チャネル) を実装すること
                tracing::warn!(
                    "MOQT: STOP_SENDING for data stream is not supported: stream_id={} error_code={:#x}",
                    stream_id.0,
                    error_code,
                );
            }
            SessionEvent::GoawayReceived {
                new_session_uri,
                timeout,
                on_request_stream,
            } => {
                // draft-ietf-moq-transport-23 §9.2 (GOAWAY): control stream の GOAWAY は
                // セッション全体の移行、request stream の GOAWAY は当該 request の移行である。
                // zakuro は 1 セッションに全トラックを載せているため per-request migration は
                // 実装しておらず、セッション移行の対象は control stream の GOAWAY のみとする。
                // URI はログ注入を避けるため Debug 表記で出力する
                let uri = String::from_utf8_lossy(&new_session_uri);
                match on_request_stream {
                    None => {
                        tracing::info!(
                            "MOQT: GOAWAY received (timeout={timeout}ms) new_session_uri={uri:?}"
                        );
                        state.goaway = Some(GoawayInfo {
                            new_session_uri,
                            timeout_ms: timeout,
                        });
                    }
                    Some(request_id) => {
                        // 当該 request のみの移行は未対応。relay がこの request を reset すると
                        // RequestTerminated として現れ、既存のリトライ経路に入る
                        tracing::info!(
                            "MOQT: GOAWAY received on a request stream (request_id={request_id}, timeout={timeout}ms) new_session_uri={uri:?}; per-request migration is not supported"
                        );
                    }
                }
            }
            // 自側が GOAWAY を送ったときだけ発行される。zakuro-moq はクライアントとして
            // GOAWAY を送らないため通常は到達しない
            SessionEvent::GoawayDrainReady => {
                tracing::debug!("MOQT: GOAWAY drain completed");
            }
            // TRACK_STATUS は送らないため通常は到達しない。未知の Mandatory Track Property を
            // 無視してセッションを継続する (draft-ietf-moq-transport-23 §3.7)
            SessionEvent::TrackStatusUnsupported {
                request_id,
                unsupported_property_types,
            } => {
                tracing::warn!(
                    "MOQT: TRACK_STATUS contains unsupported mandatory track properties: request_id={request_id} types={unsupported_property_types:?}"
                );
            }
            SessionEvent::RequestErrorReceived {
                request_id,
                error_code,
                reason,
                ..
            } => {
                // PUBLISH / SUBSCRIBE のどちらが拒否されたか分かるようにする
                // (relay は購読者のいないトラックへの PUBLISH や、publisher のいないトラックへの
                // SUBSCRIBE を REQUEST_ERROR で拒否する)
                let kind = if subscriptions
                    .as_deref()
                    .is_some_and(|subs| subs.iter().any(|s| s.request_id == Some(request_id)))
                {
                    "subscribe"
                } else {
                    "publish"
                };
                state.closed_reason = Some(format!(
                    "{kind} rejected: request_id={request_id} error_code={error_code:#x} reason={reason:?}"
                ));
            }
            SessionEvent::RequestTerminated {
                request_id, reason, ..
            } => {
                state.closed_reason = Some(format!(
                    "request terminated: request_id={request_id} {reason:?}"
                ));
            }
            SessionEvent::PublishDoneReceived { request_id, .. } => {
                state.closed_reason =
                    Some(format!("PUBLISH_DONE received: request_id={request_id}"));
            }
            SessionEvent::CloseSession(error) => {
                // `CloseSession` は「I/O 層が接続を閉じる」指示である
                state.connection_handle.close(error.code).await;
                state.closed_reason = Some(format!("{:#x} {}", error.code, error.reason));
            }
            // `PeerClosed` は I/O 層が peer 起点の transport 終了 (QUIC の
            // CONNECTION_CLOSE / WebTransport の WT_CLOSE_SESSION) を
            // `Session::recv_session_closed` で通知したときだけ発行される。
            // zakuro-moq は transport 層の peer 終了をストリーム読み込みのエラーとして扱い、
            // `recv_session_closed` を呼ばないため、この variant は到達しない。
            // 到達した場合も接続は既に閉じているため、状態を変えずに無視する
            SessionEvent::PeerClosed(_) => {}
            // namespace 操作と SUBSCRIBE_TRACKS は zakuro-moq が送らないため、これらの
            // イベントは通常は到達しない。到達してもセッションの状態を変えずに無視する
            // (draft-ietf-moq-transport-23 §9.13〜§9.18)。未知の variant を wildcard で
            // 握りつぶすと、今後の追加に気づけなくなるため、variant を明示する
            SessionEvent::PublishNamespaceReceived { .. }
            | SessionEvent::SubscribeNamespaceReceived { .. }
            | SessionEvent::SubscribeTracksReceived { .. }
            | SessionEvent::NamespaceReceived { .. }
            | SessionEvent::NamespaceDoneReceived { .. }
            | SessionEvent::PublishSkippedReceived { .. } => {}
            // publisher 専用クライアントでは扱わないイベント
            SessionEvent::FetchOkReceived { .. }
            | SessionEvent::PublishStateNotifyReceived { .. }
            | SessionEvent::SendPaddingStream { .. }
            | SessionEvent::SendPaddingDatagram { .. }
            | SessionEvent::OpenFillFetchStream { .. } => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 受信 payload のパターン検査が publisher の埋め方と一致すること
    #[test]
    fn payload_pattern_check_accepts_publisher_payload() {
        // publisher は `位置 % 251` で埋める
        let payload: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        assert!(payload_matches_pattern_from(&payload, 0));

        // 251 をまたぐ位置でも検査できること
        let long: Vec<u8> = (0..600).map(|i| (i % 251) as u8).collect();
        assert!(payload_matches_pattern_from(&long, 0));
    }

    /// 受信 payload が壊れていれば検出できること
    #[test]
    fn payload_pattern_check_detects_mismatch() {
        let mut payload: Vec<u8> = (0..100).map(|i| (i % 251) as u8).collect();
        payload[99] = 0;
        assert!(!payload_matches_pattern_from(&payload, 0));

        // 空 payload は不一致ではない
        assert!(payload_matches_pattern_from(&[], 0));
    }

    /// 遅延計測用 payload の時刻とパターンを復号できること
    #[test]
    fn latency_payload_round_trip() {
        let sent_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64
            - 5_000_000;
        let mut payload: Vec<u8> = (0..(LATENCY_TIMESTAMP_LEN + 100))
            .map(|i| (i % 251) as u8)
            .collect();
        payload[..LATENCY_TIMESTAMP_LEN].copy_from_slice(&sent_ns.to_be_bytes());
        assert!(latency_payload_ok(&payload));
        let latency = latency_ns_from_payload(&payload).expect("遅延を復号できること");
        assert!(latency >= 4_000_000, "遅延が小さすぎる: {latency}");
    }

    /// 遅延サンプルの percentile を計算できること
    #[test]
    fn latency_summary_calculates_percentiles() {
        let mut subscription = SubscriptionState::new("video".to_string());
        subscription.latencies = vec![1_000, 2_000, 3_000, 4_000, 5_000];
        let (count, p50, p95, p99, max) =
            latency_summary(&[subscription]).expect("サンプルがあること");
        assert_eq!(count, 5);
        assert_eq!((p50, p95, p99, max), (3, 4, 4, 5));
    }

    /// 最初の object は絶対 ID を Delta として送ること
    #[test]
    fn object_id_delta_uses_absolute_id_for_the_first_object() {
        assert_eq!(object_id_delta(None, 0), 0);
        assert_eq!(object_id_delta(None, 7), 7);
    }

    /// 2 つ目以降は直前の ID との差から 1 を引いた値を送ること
    #[test]
    fn object_id_delta_subtracts_one_for_later_objects() {
        assert_eq!(object_id_delta(Some(0), 1), 0);
        assert_eq!(object_id_delta(Some(4), 5), 0);
    }

    /// 送らなかった object があっても Delta がその分を吸収すること
    #[test]
    fn object_id_delta_absorbs_skipped_objects() {
        assert_eq!(object_id_delta(Some(2), 5), 2);
    }

    /// Group の最終 object だけが END_OF_GROUP の対象になること
    ///
    /// datagram には FIN が無いため、Group の最終 object に END_OF_GROUP bit を立てて
    /// Group の終端を伝える (draft-ietf-moq-transport-23 §11.2.1 (Object Datagram))。
    #[test]
    fn end_of_group_is_only_the_last_object_of_a_group() {
        // 1 Group 1 object の場合は毎回 End of Group になる
        assert!(is_end_of_group(0, 1));
        // Group の途中は End of Group ではない
        assert!(!is_end_of_group(0, 2));
        assert!(!is_end_of_group(48, 50));
        // Group の最終 object は End of Group になる
        assert!(is_end_of_group(1, 2));
        assert!(is_end_of_group(49, 50));
    }

    /// SETUP Options に PATH と AUTHORITY が載ること
    #[test]
    fn setup_options_include_path_and_authority() {
        let tracks = vec![TrackConfig {
            name: "video-0-0".to_string(),
            object_rate: 30.0,
            object_size: 1000,
            delivery: DeliveryMode::Subgroup,
        }];
        let config = SessionConfig {
            instance_id: 0,
            vc_id: 0,
            namespace: "zakuro",
            tracks: &tracks,
            authority: "relay.example.com:4433",
            path: "/",
            payload: vec![0u8; 1000].into(),
            datagram_max_size: 1160,
            subscribe_tracks: &[],
            verify_payload: false,
            migrate_on_goaway: false,
            ake_interval: Duration::from_secs(10),
        };
        let options = build_setup_options(&config, Transport::Quic);
        assert_eq!(options.path(), Some(b"/".as_slice()), "PATH が載っていない");
        assert_eq!(
            options.authority(),
            Some(b"relay.example.com:4433".as_slice()),
            "AUTHORITY が載っていない"
        );
        // WT では CONNECT が接続先を運ぶため、同じ値を SETUP に重複させない。
        let wt_options = build_setup_options(&config, Transport::WebTransport);
        assert_eq!(
            wt_options.path(),
            None,
            "WT の SETUP に PATH を載せないこと"
        );
        assert_eq!(
            wt_options.authority(),
            None,
            "WT の SETUP に AUTHORITY を載せないこと"
        );
    }

    /// LOC プロパティに Timescale と Timestamp が載ること
    #[test]
    fn loc_properties_include_timestamp_and_timescale() {
        let properties = build_loc_properties(3, 30.0);
        assert_eq!(properties.timescale(), Some(LOC_TIMESCALE));
        assert_eq!(properties.timestamp(), Some(100_000));
    }

    /// Timestamp は object 数とともに単調増加すること
    #[test]
    fn loc_timestamp_increases_with_objects() {
        let first = build_loc_properties(0, 30.0)
            .timestamp()
            .expect("Timestamp が載っていること");
        let second = build_loc_properties(1, 30.0)
            .timestamp()
            .expect("Timestamp が載っていること");
        assert!(
            first < second,
            "Timestamp が増加していない: {first} -> {second}"
        );
    }

    /// トラックごとに周期と Group あたりの object 数が決まること
    #[test]
    fn publisher_period_follows_object_rate() {
        let now = tokio::time::Instant::now();
        let publisher = Publisher::new(
            TrackConfig {
                name: "video".to_string(),
                object_rate: 40.0,
                object_size: 100,
                delivery: DeliveryMode::Subgroup,
            },
            1,
            now,
            1160,
        );
        assert_eq!(publisher.period, Duration::from_millis(25));
        assert_eq!(publisher.objects_per_group, 40);
    }

    /// Forward State がトラックごとに独立していること
    ///
    /// FORWARD は request 単位の値であり、購読者のいないトラックへの FORWARD=0 が
    /// 他のトラックの送信を止めてはならない。
    #[test]
    fn forward_state_is_per_track() {
        let now = tokio::time::Instant::now();
        let track = |name: &str| TrackConfig {
            name: name.to_string(),
            object_rate: 30.0,
            object_size: 100,
            delivery: DeliveryMode::Subgroup,
        };
        let mut video = Publisher::new(track("video"), 1, now, 1160);
        let mut audio = Publisher::new(track("audio"), 2, now, 1160);
        video.on_accepted(0);
        audio.on_accepted(2);

        // audio 宛の REQUEST_UPDATE (FORWARD=0) は audio だけを止める
        audio.on_forward_changed(false);

        assert!(
            !audio.is_due(now),
            "FORWARD=0 のトラックは送信対象にならないこと"
        );
        assert!(
            audio.deadline().is_none(),
            "FORWARD=0 のトラックは送信予定を持たないこと"
        );
        assert!(
            video.deadline().is_some(),
            "他のトラックの送信予定が消えてはならない"
        );
        assert!(
            video.is_due(tokio::time::Instant::now()),
            "他のトラックは送信対象のままであること"
        );

        // FORWARD=1 に戻ると送信対象へ復帰する
        audio.on_forward_changed(true);
        assert!(audio.deadline().is_some(), "FORWARD=1 で送信予定が戻ること");
    }

    /// フィルタ不通過でも次の送信時刻が進むこと
    ///
    /// 進めないと直後のループで再び期日到来となり、sleep せずに回り続ける。
    #[test]
    fn advance_next_send_moves_deadline_forward() {
        let now = tokio::time::Instant::now();
        let mut publisher = Publisher::new(
            TrackConfig {
                name: "video".to_string(),
                object_rate: 30.0,
                object_size: 100,
                delivery: DeliveryMode::Subgroup,
            },
            1,
            now,
            1160,
        );
        publisher.on_accepted(0);
        let before = publisher.next_send;
        publisher.advance_next_send();
        assert!(
            publisher.next_send > before,
            "次の送信時刻が進んでいない: {before:?} -> {:?}",
            publisher.next_send
        );
        assert!(!publisher.is_due(before), "進めた分だけ期日が先になること");
    }

    /// 通常のタイマージッタは catch-up すること
    #[test]
    fn advance_next_send_catches_up_timer_jitter() {
        let now = tokio::time::Instant::now();
        let mut publisher = Publisher::new(
            TrackConfig {
                name: "video".to_string(),
                object_rate: 10_000.0,
                object_size: 100,
                delivery: DeliveryMode::Subgroup,
            },
            1,
            now,
            1160,
        );
        publisher.on_accepted(0);
        publisher.next_send = now - Duration::from_millis(5);
        publisher.advance_next_send_at(now);
        assert!(
            publisher.next_send < now,
            "通常のタイマージッタで送信予定を現在時刻へ戻してはならない"
        );
    }

    /// 長い停止の後は現在時刻から送信を再開すること
    #[test]
    fn advance_next_send_resets_after_long_stall() {
        let now = tokio::time::Instant::now();
        let mut publisher = Publisher::new(
            TrackConfig {
                name: "video".to_string(),
                object_rate: 10_000.0,
                object_size: 100,
                delivery: DeliveryMode::Subgroup,
            },
            1,
            now,
            1160,
        );
        publisher.on_accepted(0);
        publisher.next_send = now - Duration::from_millis(500);
        publisher.advance_next_send_at(now);
        assert!(
            publisher.next_send > now,
            "長い停止の後は現在時刻から送信を再開すること"
        );
    }

    /// 受理前は送信予定が無く、受理後に送信対象になること
    #[test]
    fn publisher_deadline_requires_acceptance() {
        let now = tokio::time::Instant::now();
        let mut publisher = Publisher::new(
            TrackConfig {
                name: "video".to_string(),
                object_rate: 30.0,
                object_size: 100,
                delivery: DeliveryMode::Subgroup,
            },
            1,
            now,
            1160,
        );
        assert!(publisher.deadline().is_none(), "受理前は送信予定が無いこと");
        publisher.on_accepted(0);
        assert!(publisher.accepted);
        assert!(publisher.deadline().is_some(), "受理後は送信予定があること");
        publisher.on_forward_changed(false);
        assert!(
            publisher.deadline().is_none(),
            "Forward State 0 では送信予定が無いこと"
        );
    }

    /// PUBLISH の受理前は SUBSCRIBE を送らない判定になること
    #[test]
    fn publishers_ready_for_subscribe_waits_for_acceptance() {
        // PUBLISH を送っていなければ購読を開始できる
        assert!(publishers_ready_for_subscribe(&[]));

        let mut publisher = Publisher::new(
            TrackConfig {
                name: "video".to_string(),
                object_rate: 30.0,
                object_size: 100,
                delivery: DeliveryMode::Subgroup,
            },
            1,
            tokio::time::Instant::now(),
            1160,
        );
        // PUBLISH の送信前は受理待ちの対象外
        assert!(publishers_ready_for_subscribe(std::slice::from_ref(
            &publisher
        )));

        // PUBLISH の送信後、受理前は SUBSCRIBE を送らない
        publisher.request_id = Some(1);
        assert!(!publishers_ready_for_subscribe(std::slice::from_ref(
            &publisher
        )));

        // PUBLISH が受理されたら SUBSCRIBE を送れる
        publisher.accepted = true;
        assert!(publishers_ready_for_subscribe(std::slice::from_ref(
            &publisher
        )));
    }

    /// GOAWAY 受信時の移行可否の判定
    ///
    /// GOAWAY を受信していても、移行が無効な場合とプロセス終了中は移行しない。
    #[test]
    fn should_migrate_requires_goaway_and_migration_enabled() {
        assert!(should_migrate(true, true, false));
        assert!(!should_migrate(false, true, false));
        assert!(!should_migrate(true, false, false));
        assert!(!should_migrate(true, true, true));
    }

    /// 書き込み・読み込みエラーから reset のアプリケーションエラーコードを取り出せること
    ///
    /// QUIC 直接接続と WebTransport の経路は STOP_SENDING / reset のコードを
    /// [`StreamReset`](crate::moq_client::StreamReset) として `io::Error` に載せる。
    /// 載っていないエラーは `None` になり、呼び出し側は通常の失敗として扱う。
    #[test]
    fn stream_reset_code_extracts_application_error_code() {
        let reset = std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            crate::moq_client::StreamReset(0x1234),
        );
        assert_eq!(stream_reset_code(&reset), Some(0x1234));

        let other = std::io::Error::other("connection failed");
        assert_eq!(stream_reset_code(&other), None);
    }

    /// 制御ストリームの stream type を peek しても SETUP をデコードできること
    ///
    /// 制御ストリームの先頭 varint は SETUP メッセージの Type (0x2F00) が stream type を
    /// 兼ねる (draft-ietf-moq-transport-23 §6.4.1 (Unidirectional Streams) / §9.1 (SETUP))。
    /// peek でバッファを消費すると SETUP を 1 通としてデコードできなくなる。
    #[test]
    fn control_stream_type_peek_keeps_setup_decodable() {
        use shiguredo_moqt::message::Setup;

        let encoded = encode_control_stream_setup(
            &ControlMessage::Setup(Setup {
                options: SetupOptions::new(),
            }),
            DEFAULT_MAX_CONTROL_MESSAGE_SIZE,
        )
        .expect("SETUP をエンコードできること");
        let mut decoder = MessageDecoder::new(DEFAULT_MAX_CONTROL_MESSAGE_SIZE);
        decoder.push(&encoded);

        assert_eq!(
            peek_control_stream_type(&decoder).expect("stream type を peek できること"),
            Some(shiguredo_moqt::stream::SETUP_STREAM_TYPE),
            "制御ストリームの先頭 varint は SETUP の Type であること"
        );

        let message = decoder
            .try_decode_message()
            .expect("制御メッセージをデコードできること")
            .expect("SETUP が 1 通そろっていること");
        assert!(
            matches!(message, ControlMessage::Setup(_)),
            "peek の後も SETUP の Type が読めること"
        );
    }
}
