// ============================================================================
// Config / Writer / Client
// ============================================================================

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use ake::config::EngineConfig;
use ake::engine::Engine;
use ake::event::Event;
use ake::id::TableId;
use ake::notification::Notification;
use shiguredo_webrtc::{rtc_log_info, rtc_log_warning};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, ErrorMessage, Result};

use super::module::STATS_CHANNEL_CAPACITY;
use super::rows::{
    InsertConnectionLifecycleRow, InsertConnectionRow, InsertZakuroRow, InsertZakuroScenarioRow,
    RtcStatsCandidatePairRow, RtcStatsCertificateRow, RtcStatsCodecRow, RtcStatsDataChannelRow,
    RtcStatsInboundRtpRow, RtcStatsLocalCandidateRow, RtcStatsMediaPlayoutRow,
    RtcStatsMediaSourceRow, RtcStatsOutboundRtpRow, RtcStatsPeerConnectionRow,
    RtcStatsRemoteCandidateRow, RtcStatsRemoteInboundRtpRow, RtcStatsRemoteOutboundRtpRow,
    RtcStatsTransportRow, StatsSample, WriteCommand, candidate_pair_batch, certificate_batch,
    codec_batch, connection_batch, data_channel_batch, inbound_rtp_batch, lifecycle_batch,
    local_candidate_batch, media_playout_batch, media_source_batch, outbound_rtp_batch,
    peer_connection_batch, remote_candidate_batch, remote_inbound_rtp_batch,
    remote_outbound_rtp_batch, scenario_batch, transport_batch, zakuro_batch,
};
use super::runner::FileStore;
use super::schema::table_specs;

/// 統計サンプルを 1 フラッシュにまとめる待ち時間
///
/// 1 秒間隔の tick を接続横断で 1 回のバッチ追加にする。
/// この窓より短い間隔で同じ接続のサンプルが 2 回到着することは通常ない。
const FLUSH_INTERVAL: Duration = Duration::from_millis(200);

/// ake エンジンへ時刻の経過を通知する間隔
///
/// ake は時計を持たないため、Row Group の書き出し (既定 5 秒) とセグメントの
/// ローテーション (既定 5 秒) を Event::Tick で判断する。1 秒に 1 回で十分である。
const TICK_INTERVAL: Duration = Duration::from_secs(1);

/// 書き込んだサンプル数と行数をログに出す間隔
const WRITE_REPORT_INTERVAL: Duration = Duration::from_secs(30);

/// 追加や確定の連続エラーの閾値。超えたら writer を停止する
const MAX_CONSECUTIVE_ERRORS: u32 = 10;

/// Parquet ストア (ake) writer の起動設定
#[derive(Debug, Clone)]
pub(crate) struct ParquetWriterConfig {
    /// ストアのルートディレクトリ (main 側で output_dir から作る)
    pub(crate) store_root: PathBuf,
    /// VirtualClient の get_stats 呼び出し間隔
    pub(crate) interval: Duration,
    /// `--no-parquet-output` 指定時は false
    pub(crate) enabled: bool,
}

/// Parquet 統計書き込みのライフサイクルを管理する
///
/// `start` で writer task を起動し、`client` 経由でコマンドを送る。
/// disabled 時は `join_handle = None` で task を起動しない。
pub(crate) struct ParquetStatsWriter {
    join_handle: Option<tokio::task::JoinHandle<()>>,
    reporter_handle: Option<tokio::task::JoinHandle<()>>,
    reporter_token: CancellationToken,
    client: ParquetClient,
}

impl ParquetStatsWriter {
    /// writer task を起動し、init readiness ハンドシェイクでエンジンの初期化完了を待つ
    ///
    /// `config.enabled == false` のときは task を起動せず noop クライアントを返す。
    pub(crate) async fn start(config: ParquetWriterConfig) -> Result<Self> {
        if !config.enabled {
            return Ok(Self {
                join_handle: None,
                reporter_handle: None,
                reporter_token: CancellationToken::new(),
                client: ParquetClient::noop(),
            });
        }

        let (init_tx, init_rx) =
            tokio::sync::oneshot::channel::<std::result::Result<(), AppError>>();
        // 制御コマンドは接続数に比例するだけなので、同期コンテキスト (シグナリングコールバック)
        // から待たずに送れる unbounded にする。統計サンプルの洪水で埋まらない。
        let (control_tx, control_rx) = mpsc::unbounded_channel::<WriteCommand>();
        let (stats_tx, stats_rx) = mpsc::channel::<StatsSample>(STATS_CHANNEL_CAPACITY);
        let dropped_count = Arc::new(AtomicU64::new(0));
        let dropped_for_writer = Arc::clone(&dropped_count);
        let store = FileStore::new(config.store_root);
        let started = Instant::now();
        // ake は時計を持たないため、起動時の実時刻をパーティションの起点として渡す。
        // 既定値の 0 のままにすると Unix エポック起点のパーティションへ書いてしまう。
        // 単調時計の起点は 0 とし、以降は started からの経過ミリ秒を渡す。
        let initial_wall_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or_default();

        let join_handle = tokio::task::spawn_blocking(move || {
            // ake は Sans I/O のため、起動時のファイル列挙とテーブルの作成を
            // ここで実行してから受信ループへ進む
            let init_result: std::result::Result<(Engine, TableIds), AppError> = (|| {
                let mut engine_config = EngineConfig::new();
                engine_config.initial_wall_ms = initial_wall_ms;
                let mut engine = Engine::new(engine_config).map_err(AppError::from)?;
                store.run(&mut engine)?;
                let mut ready: Option<(usize, usize)> = None;
                while let Some(notification) = engine.poll_notification() {
                    match notification {
                        Notification::Ready {
                            deleted_incomplete_segments,
                            deleted_superseded_segments,
                            ..
                        } => {
                            ready =
                                Some((deleted_incomplete_segments, deleted_superseded_segments));
                        }
                        Notification::RecoveryFailed { reason } => {
                            return Err(AppError::Message(ErrorMessage::new(format!(
                                "parquet engine failed to recover the store: {reason}"
                            ))));
                        }
                        other => {
                            return Err(AppError::Message(ErrorMessage::new(format!(
                                "unexpected engine notification at init: {other:?}"
                            ))));
                        }
                    }
                }
                let Some((deleted_incomplete, deleted_superseded)) = ready else {
                    return Err(AppError::Message(ErrorMessage::new(
                        "parquet engine did not become ready",
                    )));
                };
                if deleted_incomplete > 0 || deleted_superseded > 0 {
                    rtc_log_info!(
                        "[parquet] recovered existing segments: incomplete={}, superseded={}",
                        deleted_incomplete,
                        deleted_superseded
                    );
                }
                let tables = TableIds::create(&mut engine)?;
                Ok((engine, tables))
            })();

            let (engine, tables) = match init_result {
                Ok(pair) => {
                    let _ = init_tx.send(Ok(()));
                    pair
                }
                Err(e) => {
                    // init 失敗時は main 側に通知する (writer の既定の挙動)
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };

            rtc_log_info!(
                "[parquet] writer started: root={:?}, interval={:.2}s",
                store.root(),
                config.interval.as_secs_f64()
            );

            // writer 本体: Handle::current().block_on で recv ループを回す
            let handle = tokio::runtime::Handle::current();
            let _entered = handle.enter();
            handle.block_on(writer_run_loop(
                engine,
                store,
                tables,
                control_rx,
                stats_rx,
                dropped_for_writer,
                started,
            ));

            rtc_log_info!("[parquet] writer stopped");
        });

        // init readiness を待つ (spawn_blocking 側で init_tx.send が呼ばれるまで await)
        init_rx.await.map_err(|_| {
            AppError::Message(ErrorMessage::new("parquet writer aborted during init"))
        })??;

        let client = ParquetClient {
            control: Some(control_tx),
            stats: Some(stats_tx),
            dropped_count,
        };

        // reporter task (dropped_count の定期 warn) は writer 本体とは別 task に分離する
        // (writer 本体 select に並べると最大スケール時に reporter が starvation するため)
        let reporter_dropped = Arc::clone(&client.dropped_count);
        let reporter_token = CancellationToken::new();
        let reporter_handle = tokio::spawn(reporter_loop(reporter_dropped, reporter_token.clone()));

        Ok(Self {
            join_handle: Some(join_handle),
            reporter_handle: Some(reporter_handle),
            reporter_token,
            client,
        })
    }

    /// main 側の client を返す (InsertZakuro / Scenario / shutdown 用)
    pub(crate) fn client(&self) -> ParquetClient {
        self.client.clone()
    }

    /// shutdown ハンドシェイク後に writer task の完了を待つ
    ///
    /// 呼び出し側は事前に `client.send_control(InsertZakuroStop)` で
    /// stop 行の追加を送り、その後 `drop(client)` で
    /// main 側の Sender を drop してから呼ぶ。
    ///
    /// 本メソッド自身も `ParquetStatsWriter` が保持する `client` (Sender) を
    /// 先に drop する。これをしないとチャネルが閉じず writer の
    /// `recv().await` が永久に戻り、`join` がハングする。
    pub(crate) async fn join(self) -> Result<()> {
        // writer 終了条件は「全 Sender drop」。Self 内の client も Sender を持つ。
        drop(self.client);

        if let Some(h) = self.join_handle {
            h.await.map_err(|e| {
                AppError::Message(ErrorMessage::new(format!(
                    "parquet writer task panicked: {e}"
                )))
            })?;
        }
        // reporter task を停止する
        self.reporter_token.cancel();
        if let Some(h) = self.reporter_handle {
            let _ = h.await;
        }
        Ok(())
    }
}

/// VirtualClient / main 側から writer task へコマンドを送るハンドル
///
/// `clone()` で複数箇所に配れる。`control == None` のときは disabled
/// (`--no-parquet-output`) で全操作が no-op になる。
#[derive(Clone)]
pub(crate) struct ParquetClient {
    /// 接続行、ライフサイクル、codec、起動情報。unbounded。
    pub(crate) control: Option<mpsc::UnboundedSender<WriteCommand>>,
    /// 接続 1 本 × 1 tick の統計サンプル。
    pub(crate) stats: Option<mpsc::Sender<StatsSample>>,
    /// 書けなかった統計サンプル数 (tick 単位。行数ではない)
    pub(crate) dropped_count: Arc<AtomicU64>,
}

impl ParquetClient {
    /// disabled 状態の noop クライアントを生成する
    pub(crate) fn noop() -> Self {
        Self {
            control: None,
            stats: None,
            dropped_count: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Parquet 出力が有効かどうか
    pub(crate) fn is_enabled(&self) -> bool {
        self.control.is_some()
    }

    /// 制御コマンドを送る
    ///
    /// チャネルは unbounded なので、receiver が生きていれば欠落しない。
    /// 無効時は何もしない。
    pub(crate) fn send_control(&self, cmd: WriteCommand) {
        if let Some(tx) = &self.control
            && let Err(e) = tx.send(cmd)
        {
            rtc_log_warning!("[parquet] control send failed: channel closed, error={e}");
        }
    }

    /// 統計サンプルを 1 tick ぶん送る
    ///
    /// 満杯または receiver が閉じているときはサンプル全体を捨て、
    /// `dropped_count` を 1 増やす。行単位では捨てない。
    pub(crate) fn try_send_stats(&self, sample: StatsSample) {
        let Some(tx) = &self.stats else {
            return;
        };
        if tx.try_send(sample).is_err() {
            self.dropped_count.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// ake エンジンのテーブル ID
///
/// `schema.rs` の `table_specs` の順序で作った TableId を保持する。
/// 各テーブルへのバッチ追加と対応付けるための構造体。
struct TableIds {
    zakuro: TableId,
    scenario: TableId,
    connection: TableId,
    lifecycle: TableId,
    codec: TableId,
    inbound: TableId,
    outbound: TableId,
    media_source: TableId,
    remote_inbound: TableId,
    remote_outbound: TableId,
    data_channel: TableId,
    transport: TableId,
    candidate_pair: TableId,
    local_candidate: TableId,
    remote_candidate: TableId,
    peer_connection: TableId,
    media_playout: TableId,
    certificate: TableId,
}

impl TableIds {
    /// すべてのテーブルをエンジンに作って ID を揃える
    ///
    /// `table_specs` の順序が TableId の値になる。
    fn create(engine: &mut Engine) -> std::result::Result<Self, ake::error::Error> {
        let specs = table_specs()?;
        let mut ids = Vec::with_capacity(specs.len());
        for spec in &specs {
            ids.push(engine.create_table(spec.name, spec.schema.clone())?);
        }
        let mut ids = ids.into_iter();
        let mut next = || {
            ids.next()
                .expect("never fails: the number of ids matches the fields")
        };
        Ok(Self {
            zakuro: next(),
            scenario: next(),
            connection: next(),
            lifecycle: next(),
            codec: next(),
            inbound: next(),
            outbound: next(),
            media_source: next(),
            remote_inbound: next(),
            remote_outbound: next(),
            data_channel: next(),
            transport: next(),
            candidate_pair: next(),
            local_candidate: next(),
            remote_candidate: next(),
            peer_connection: next(),
            media_playout: next(),
            certificate: next(),
        })
    }
}

/// writer task 本体の受信ループ
///
/// 制御コマンドは欠落させない。統計サンプルは短い窓でまとめ、同じ接続の
/// 未書き込みサンプルが複数あれば最新だけを残す。1 フラッシュ分の行は
/// ake エンジンに追加したあと、すぐコミットして Parquet セグメントとして
/// 公開する (エンジンが依頼する I/O は同じスレッドで実行する)。
///
/// 両方の Sender が drop されるとループを抜ける。抜けたあと最後のデータを
/// 確定してから writer を終了する。
async fn writer_run_loop(
    mut engine: Engine,
    store: FileStore,
    tables: TableIds,
    mut control_rx: mpsc::UnboundedReceiver<WriteCommand>,
    mut stats_rx: mpsc::Receiver<StatsSample>,
    dropped_count: Arc<AtomicU64>,
    started: Instant,
) {
    let mut consecutive_errors: u32 = 0;
    let mut control_open = true;
    let mut stats_open = true;
    let mut reported_at = Instant::now();
    let mut samples_since_report: u64 = 0;
    let mut rows_since_report: u64 = 0;
    let mut tick = tokio::time::interval(TICK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if !control_open && !stats_open {
            break;
        }

        let mut controls: Vec<WriteCommand> = Vec::new();
        let mut pending: HashMap<(u32, u32), StatsSample> = HashMap::new();
        let mut replaced: u64 = 0;

        tokio::select! {
            biased;
            cmd = control_rx.recv(), if control_open => {
                push_control(&mut controls, &mut control_open, cmd);
            }
            sample = stats_rx.recv(), if stats_open => {
                push_sample(&mut pending, &mut replaced, &mut stats_open, sample);
            }
            _ = tick.tick() => {
                if let Err(error) = handle_tick(&mut engine, &store, &dropped_count, &started) {
                    rtc_log_warning!("[parquet] tick failed: error={error}");
                    consecutive_errors += 1;
                    if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        rtc_log_warning!(
                            "[parquet] too many consecutive tick errors ({consecutive_errors}), stopping writer"
                        );
                        break;
                    }
                }
            }
        }

        if controls.is_empty() && pending.is_empty() {
            continue;
        }

        drain_available(
            &mut control_rx,
            &mut stats_rx,
            &mut control_open,
            &mut stats_open,
            &mut controls,
            &mut pending,
            &mut replaced,
        );

        if control_open || stats_open {
            let deadline = Instant::now() + FLUSH_INTERVAL;
            loop {
                let rest = deadline.saturating_duration_since(Instant::now());
                if rest.is_zero() {
                    break;
                }
                tokio::select! {
                    biased;
                    cmd = control_rx.recv(), if control_open => {
                        push_control(&mut controls, &mut control_open, cmd);
                    }
                    sample = stats_rx.recv(), if stats_open => {
                        push_sample(&mut pending, &mut replaced, &mut stats_open, sample);
                    }
                    _ = tokio::time::sleep(rest) => break,
                }
                if !control_open && !stats_open {
                    break;
                }
            }
            drain_available(
                &mut control_rx,
                &mut stats_rx,
                &mut control_open,
                &mut stats_open,
                &mut controls,
                &mut pending,
                &mut replaced,
            );
        }

        if controls.is_empty() && pending.values().all(|sample| !sample.has_rows()) {
            continue;
        }

        // report の対象は「送られた」サンプル数と行数。フラッシュの成否とは別に数える
        samples_since_report += pending.len() as u64;
        rows_since_report += pending
            .values()
            .map(|sample| sample.row_count() as u64)
            .sum::<u64>();

        match flush_writes(
            &mut engine,
            &store,
            &tables,
            &controls,
            pending,
            started.elapsed().as_millis() as u64,
            &dropped_count,
        ) {
            Ok(false) => consecutive_errors = 0,
            Ok(true) => consecutive_errors += 1,
            Err(error) => {
                consecutive_errors += 1;
                rtc_log_warning!(
                    "[parquet] flush failed: error={error}, consecutive={consecutive_errors}"
                );
            }
        }
        if replaced > 0 {
            dropped_count.fetch_add(replaced, Ordering::Relaxed);
        }
        if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
            rtc_log_warning!(
                "[parquet] too many consecutive write errors ({consecutive_errors}), stopping writer"
            );
            break;
        }
        if reported_at.elapsed() >= WRITE_REPORT_INTERVAL && samples_since_report > 0 {
            rtc_log_info!(
                "[parquet] wrote samples={} rows={} dropped_total={}",
                samples_since_report,
                rows_since_report,
                dropped_count.load(Ordering::Relaxed)
            );
            samples_since_report = 0;
            rows_since_report = 0;
            reported_at = Instant::now();
        }
    }

    // 最後に追加したデータを確定する。ループ内の各フラッシュでコミット済みのため、
    // 通常ここで公開待ちのセグメントはない。tick が生んだ I/O やコンパクションの
    // 終了を待つための処理である。
    finish(&mut engine, &store, &dropped_count);
}

/// すでに届いているコマンドを、待たずに全部取り出す
fn drain_available(
    control_rx: &mut mpsc::UnboundedReceiver<WriteCommand>,
    stats_rx: &mut mpsc::Receiver<StatsSample>,
    control_open: &mut bool,
    stats_open: &mut bool,
    controls: &mut Vec<WriteCommand>,
    pending: &mut HashMap<(u32, u32), StatsSample>,
    replaced: &mut u64,
) {
    if *control_open {
        loop {
            match control_rx.try_recv() {
                Ok(cmd) => controls.push(cmd),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    *control_open = false;
                    break;
                }
            }
        }
    }
    if *stats_open {
        loop {
            match stats_rx.try_recv() {
                Ok(sample) => {
                    if absorb_sample(pending, sample) {
                        *replaced += 1;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    *stats_open = false;
                    break;
                }
            }
        }
    }
}

fn push_control(
    controls: &mut Vec<WriteCommand>,
    control_open: &mut bool,
    cmd: Option<WriteCommand>,
) {
    match cmd {
        Some(cmd) => controls.push(cmd),
        None => *control_open = false,
    }
}

fn push_sample(
    pending: &mut HashMap<(u32, u32), StatsSample>,
    replaced: &mut u64,
    stats_open: &mut bool,
    sample: Option<StatsSample>,
) {
    match sample {
        Some(sample) => {
            if absorb_sample(pending, sample) {
                *replaced += 1;
            }
        }
        None => *stats_open = false,
    }
}

/// 同じ接続の未書き込みサンプルを最新で置き換える
///
/// 戻り値は、置き換えで 1 サンプル捨てたか。
fn absorb_sample(pending: &mut HashMap<(u32, u32), StatsSample>, sample: StatsSample) -> bool {
    let key = (sample.instance_id, sample.vc_id);
    pending.insert(key, sample).is_some()
}

/// ake エンジンへ時刻の経過を通知し、生じた I/O を実行する
///
/// セグメントのローテーション (既定 5 秒) やコンパクションの開始は
/// `Event::Tick` を契機にする。tick の間に開いたセグメントがあれば、
/// ここで確定と公開まで進む。
fn handle_tick(
    engine: &mut Engine,
    store: &FileStore,
    dropped_count: &AtomicU64,
    started: &Instant,
) -> Result<()> {
    let now_ms = started.elapsed().as_millis() as u64;
    engine
        .handle_event(Event::Tick { now_ms })
        .map_err(|error| AppError::Message(ErrorMessage::new(format!("{error}"))))?;
    store.run(engine)?;
    drain_notifications(engine, dropped_count);
    Ok(())
}

/// 1 フラッシュ分の行を ake エンジンに追加し、確定して Parquet セグメントとして公開する
///
/// 戻り値は、テーブルの一部でも追加や確定に失敗したか (連続エラーの材料)。
/// 1 つのテーブルの追加に失敗しても、他のテーブルはそのまま追加する。
/// 失敗した行はエンジンの状態を変えないため書き直さず、欠落として数える。
///
/// 制御コマンドは行数が少ないため行構造体をクローンして集める。
/// 統計サンプルは move で取り出す (クローンを避けるため)。
fn flush_writes(
    engine: &mut Engine,
    store: &FileStore,
    tables: &TableIds,
    controls: &[WriteCommand],
    samples: HashMap<(u32, u32), StatsSample>,
    monotonic_ms: u64,
    dropped_count: &AtomicU64,
) -> Result<bool> {
    let mut zakuro_rows: Vec<InsertZakuroRow> = Vec::new();
    let mut scenarios: Vec<InsertZakuroScenarioRow> = Vec::new();
    let mut connections: Vec<InsertConnectionRow> = Vec::new();
    let mut lifecycles: Vec<InsertConnectionLifecycleRow> = Vec::new();
    let mut codecs: Vec<RtcStatsCodecRow> = Vec::new();
    let mut local_candidates: Vec<RtcStatsLocalCandidateRow> = Vec::new();
    let mut remote_candidates: Vec<RtcStatsRemoteCandidateRow> = Vec::new();
    let mut certificates: Vec<RtcStatsCertificateRow> = Vec::new();
    for command in controls {
        match command {
            WriteCommand::InsertZakuro(row) => zakuro_rows.push((**row).clone()),
            WriteCommand::InsertZakuroStop { stop_timestamp } => {
                zakuro_rows.push(InsertZakuroRow::stop(*stop_timestamp));
            }
            WriteCommand::InsertZakuroScenario(row) => scenarios.push((**row).clone()),
            WriteCommand::InsertConnection(row) => connections.push((**row).clone()),
            WriteCommand::InsertConnectionLifecycle(row) => lifecycles.push((**row).clone()),
            WriteCommand::InsertRtcStatsCodec(row) => codecs.push((**row).clone()),
            WriteCommand::InsertRtcStatsLocalCandidate(row) => {
                local_candidates.push((**row).clone());
            }
            WriteCommand::InsertRtcStatsRemoteCandidate(row) => {
                remote_candidates.push((**row).clone());
            }
            WriteCommand::InsertRtcStatsCertificate(row) => {
                certificates.push((**row).clone());
            }
        }
    }

    // 統計サンプルは move でテーブルごとに振り分ける (クローンを避ける)
    let mut inbound: Vec<RtcStatsInboundRtpRow> = Vec::new();
    let mut outbound: Vec<RtcStatsOutboundRtpRow> = Vec::new();
    let mut media_source: Vec<RtcStatsMediaSourceRow> = Vec::new();
    let mut remote_inbound: Vec<RtcStatsRemoteInboundRtpRow> = Vec::new();
    let mut remote_outbound: Vec<RtcStatsRemoteOutboundRtpRow> = Vec::new();
    let mut data_channel: Vec<RtcStatsDataChannelRow> = Vec::new();
    let mut transport: Vec<RtcStatsTransportRow> = Vec::new();
    let mut candidate_pair: Vec<RtcStatsCandidatePairRow> = Vec::new();
    let mut peer_connection: Vec<RtcStatsPeerConnectionRow> = Vec::new();
    let mut media_playout: Vec<RtcStatsMediaPlayoutRow> = Vec::new();
    for (_, sample) in samples {
        inbound.extend(sample.inbound);
        outbound.extend(sample.outbound);
        media_source.extend(sample.media_source);
        remote_inbound.extend(sample.remote_inbound);
        remote_outbound.extend(sample.remote_outbound);
        data_channel.extend(sample.data_channel);
        transport.extend(sample.transport);
        candidate_pair.extend(sample.candidate_pair);
        peer_connection.extend(sample.peer_connection);
        media_playout.extend(sample.media_playout);
    }

    let mut had_error = false;
    had_error |= append_rows(
        engine,
        tables.zakuro,
        "zakuro",
        &zakuro_rows,
        monotonic_ms,
        zakuro_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.scenario,
        "zakuro_scenario",
        &scenarios,
        monotonic_ms,
        scenario_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.connection,
        "connection",
        &connections,
        monotonic_ms,
        connection_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.lifecycle,
        "connection_lifecycle",
        &lifecycles,
        monotonic_ms,
        lifecycle_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.codec,
        "rtc_stats_codec",
        &codecs,
        monotonic_ms,
        codec_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.inbound,
        "rtc_stats_inbound_rtp",
        &inbound,
        monotonic_ms,
        inbound_rtp_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.outbound,
        "rtc_stats_outbound_rtp",
        &outbound,
        monotonic_ms,
        outbound_rtp_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.media_source,
        "rtc_stats_media_source",
        &media_source,
        monotonic_ms,
        media_source_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.remote_inbound,
        "rtc_stats_remote_inbound_rtp",
        &remote_inbound,
        monotonic_ms,
        remote_inbound_rtp_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.remote_outbound,
        "rtc_stats_remote_outbound_rtp",
        &remote_outbound,
        monotonic_ms,
        remote_outbound_rtp_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.data_channel,
        "rtc_stats_data_channel",
        &data_channel,
        monotonic_ms,
        data_channel_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.transport,
        "rtc_stats_transport",
        &transport,
        monotonic_ms,
        transport_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.candidate_pair,
        "rtc_stats_candidate_pair",
        &candidate_pair,
        monotonic_ms,
        candidate_pair_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.local_candidate,
        "rtc_stats_local_candidate",
        &local_candidates,
        monotonic_ms,
        local_candidate_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.remote_candidate,
        "rtc_stats_remote_candidate",
        &remote_candidates,
        monotonic_ms,
        remote_candidate_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.peer_connection,
        "rtc_stats_peer_connection",
        &peer_connection,
        monotonic_ms,
        peer_connection_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.media_playout,
        "rtc_stats_media_playout",
        &media_playout,
        monotonic_ms,
        media_playout_batch,
        dropped_count,
    );
    had_error |= append_rows(
        engine,
        tables.certificate,
        "rtc_stats_certificate",
        &certificates,
        monotonic_ms,
        certificate_batch,
        dropped_count,
    );

    // 追加した行を確定して Parquet セグメントとして公開する
    if let Err(error) = engine.commit() {
        rtc_log_warning!("[parquet] commit failed: error={error}");
        return Ok(true);
    }
    if let Err(error) = store.run(engine) {
        rtc_log_warning!("[parquet] io failed: error={error}");
        return Ok(true);
    }
    drain_notifications(engine, dropped_count);
    Ok(had_error)
}

/// 1 テーブル分の行をバッチにしてエンジンへ追加する
///
/// 失敗した場合は行を欠落として数え、`true` を返す (連続エラーの材料)。
/// エンジンの状態は `append` が失敗しても変化しないため、後続のテーブルは
/// そのまま追加できる。
fn append_rows<T>(
    engine: &mut Engine,
    table: TableId,
    table_name: &str,
    rows: &[T],
    monotonic_ms: u64,
    batch: impl Fn(&[T]) -> std::result::Result<ake::parquet::column::ColumnBatch, ake::error::Error>,
    dropped_count: &AtomicU64,
) -> bool {
    if rows.is_empty() {
        return false;
    }
    let result = batch(rows).map_err(AppError::from).and_then(|batch| {
        match engine.append(table, &batch, monotonic_ms) {
            Ok(()) => Ok(()),
            Err(error) => Err(AppError::from(error)),
        }
    });
    match result {
        Ok(()) => false,
        Err(error) => {
            dropped_count.fetch_add(rows.len() as u64, Ordering::Relaxed);
            rtc_log_warning!(
                "[parquet] append failed: table={table_name}, rows={}, error={error}",
                rows.len()
            );
            true
        }
    }
}

/// エンジンの通知を取り出してログへ出す
///
/// 頻発する通知 (SegmentSealed / CommitCompleted) はログを出さない。
fn drain_notifications(engine: &mut Engine, dropped_count: &AtomicU64) {
    while let Some(notification) = engine.poll_notification() {
        match notification {
            Notification::Ready { .. } | Notification::RecoveryFailed { .. } => {
                // 初期化時にしか現れないはずの通知
                rtc_log_warning!("[parquet] unexpected engine notification in the loop");
            }
            Notification::SegmentSealed { .. } => {}
            Notification::CommitCompleted { .. } => {}
            // 保持期間を設定していないため、次の 3 つは通常は到達しない。
            // 将来の設定追加に備えて、ワイルドカードではなく個別に扱う。
            Notification::PartitionDropped {
                table,
                partition_start_ms,
                segments,
                bytes,
            } => {
                rtc_log_info!(
                    "[parquet] partition dropped: table={table}, partition_start_ms={partition_start_ms}, segments={segments}, bytes={bytes}"
                );
            }
            Notification::PartitionDropFailed {
                table,
                partition_start_ms,
                segments,
                bytes,
            } => {
                rtc_log_warning!(
                    "[parquet] partition drop failed: table={table}, partition_start_ms={partition_start_ms}, segments={segments}, bytes={bytes}"
                );
            }
            Notification::CompactionCancelledByRetention => {
                rtc_log_info!(
                    "[parquet] compaction cancelled: an input partition was dropped by retention"
                );
            }
            Notification::SegmentFailed {
                path, lost_rows, ..
            } => {
                dropped_count.fetch_add(lost_rows, Ordering::Relaxed);
                rtc_log_warning!("[parquet] segment failed: path={path:?}, lost_rows={lost_rows}");
            }
            Notification::CommitFailed { commit } => {
                rtc_log_warning!("[parquet] commit failed: commit={}", commit.get());
            }
            Notification::CompactionCompleted { segment, replaced } => {
                rtc_log_info!(
                    "[parquet] compaction completed: path={:?}, replaced={}",
                    segment.path,
                    replaced.len()
                );
            }
            Notification::CompactionFailed { skipped } => {
                rtc_log_warning!("[parquet] compaction failed: skipped={skipped:?}");
            }
        }
    }
}

/// 残ったデータをすべて確定して writer を終える
///
/// ループ内の各フラッシュでコミット済みのため、通常ここで公開待ちのセグメントは
/// ない。tick が生んだ I/O やコンパクションの終了を待つための処理である。
fn finish(engine: &mut Engine, store: &FileStore, dropped_count: &AtomicU64) {
    if let Err(error) = engine.commit() {
        rtc_log_warning!("[parquet] final commit failed: error={error}");
    }
    if let Err(error) = store.run(engine) {
        rtc_log_warning!("[parquet] final io failed: error={error}");
    }
    drain_notifications(engine, dropped_count);
}

/// dropped_count を 5 秒ごとに warn 出力する reporter task
async fn reporter_loop(dropped_count: Arc<AtomicU64>, token: CancellationToken) {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last: u64 = 0;
    loop {
        tokio::select! {
            _ = token.cancelled() => break,
            _ = interval.tick() => {
                let total = dropped_count.load(Ordering::Relaxed);
                let delta = total - last;
                last = total;
                if delta > 0 {
                    rtc_log_warning!(
                        "[parquet] dropped stats samples: total={}, since_last={}",
                        total,
                        delta
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;
    use std::sync::atomic::AtomicU64;
    use std::time::SystemTime;

    use ake::parquet::column::Values;
    use ake::parquet::reader::ParquetReader;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use crate::parquet_stats::rows::ConnectionIds;
    use crate::parquet_stats::stats_json::parse_rtc_stats;

    /// テスト用にエンジンを起動しテーブルを作って、(TempDir, Engine, FileStore, TableIds) を返す
    fn setup_engine() -> (tempfile::TempDir, Engine, FileStore, TableIds) {
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let store = FileStore::new(dir.path().to_path_buf());
        // テストでは実時刻に依存しないよう、パーティションの起点を既定値 (0) のままにする
        let mut engine = Engine::new(EngineConfig::new()).expect("エンジンを作れること");
        store.run(&mut engine).expect("起動時の復旧に成功すること");
        while engine.poll_notification().is_some() {}
        let tables = TableIds::create(&mut engine).expect("テーブルを作れること");
        (dir, engine, store, tables)
    }

    /// テーブルのセグメントの並びを返す (連番の昇順)
    fn list_segment_files(root: &Path, table: &str) -> Vec<std::path::PathBuf> {
        let dir = root.join("tables").join(table);
        let mut paths = Vec::new();
        collect_segment_files(&dir, &mut paths);
        paths.sort();
        paths
    }

    /// パーティションのディレクトリを再帰的にたどって Parquet セグメントを集める
    fn collect_segment_files(dir: &Path, paths: &mut Vec<std::path::PathBuf>) {
        let read = match std::fs::read_dir(dir) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                panic!("セグメントのディレクトリを読めない: dir={dir:?}, error={error}")
            }
        };
        for entry in read {
            let path = entry.expect("エントリが読めること").path();
            if path.is_dir() {
                collect_segment_files(&path, paths);
            } else if path.extension().is_some_and(|ext| ext == "parquet") {
                paths.push(path);
            }
        }
    }

    /// セグメントを全部読み、指定した名前の Int64 カラムの値 (NULL は None) を返す
    fn read_i64_values(root: &Path, table: &str, column_name: &str) -> Vec<Option<i64>> {
        let mut values = Vec::new();
        for path in list_segment_files(root, table) {
            let bytes = std::fs::read(&path).expect("セグメントを読めること");
            let reader = ParquetReader::new(&bytes).expect("Parquet として読めること");
            let index = reader
                .schema()
                .fields()
                .iter()
                .position(|field| field.name() == column_name)
                .unwrap_or_else(|| panic!("テーブル {table} にカラム {column_name} が無い"));
            for group in 0..reader.num_row_groups() {
                let batch = reader
                    .read_row_group(group, 100_000)
                    .expect("Row Group を読めること");
                let column = &batch.columns()[index];
                let Values::Int64(list) = column.values() else {
                    panic!("カラム {column_name} は Int64 ではない");
                };
                for (i, value) in list.iter().enumerate() {
                    if column.validity().is_none_or(|validity| validity[i]) {
                        values.push(Some(*value));
                    } else {
                        values.push(None);
                    }
                }
            }
        }
        values
    }

    /// セグメントを全部読み、指定した名前の文字列カラムの値 (NULL は None) を返す
    fn read_string_values(root: &Path, table: &str, column_name: &str) -> Vec<Option<String>> {
        let mut values = Vec::new();
        for path in list_segment_files(root, table) {
            let bytes = std::fs::read(&path).expect("セグメントを読めること");
            let reader = ParquetReader::new(&bytes).expect("Parquet として読めること");
            let index = reader
                .schema()
                .fields()
                .iter()
                .position(|field| field.name() == column_name)
                .unwrap_or_else(|| panic!("テーブル {table} にカラム {column_name} が無い"));
            for group in 0..reader.num_row_groups() {
                let batch = reader
                    .read_row_group(group, 100_000)
                    .expect("Row Group を読めること");
                let column = &batch.columns()[index];
                let Values::String(list) = column.values() else {
                    panic!("カラム {column_name} は String ではない");
                };
                for (i, value) in list.iter().enumerate() {
                    if column.validity().is_none_or(|validity| validity[i]) {
                        values.push(Some(value.clone()));
                    } else {
                        values.push(None);
                    }
                }
            }
        }
        values
    }

    #[test]
    fn reporter_loop_stops_on_cancellation() {
        let rt = tokio::runtime::Runtime::new().expect("runtime を作成できること");
        rt.block_on(async {
            let token = CancellationToken::new();
            let dropped_count = Arc::new(AtomicU64::new(0));
            let handle = tokio::spawn(reporter_loop(dropped_count, token.clone()));
            token.cancel();
            handle
                .await
                .expect("reporter_loop が CancellationToken で停止すること");
        });
    }

    #[test]
    fn send_control_logs_error_on_closed_channel() {
        let (tx, rx) = mpsc::unbounded_channel::<WriteCommand>();
        drop(rx);
        let client = ParquetClient {
            control: Some(tx),
            stats: None,
            dropped_count: Arc::new(AtomicU64::new(0)),
        };
        // パニックせず正常に終了すること
        client.send_control(WriteCommand::InsertZakuroStop {
            stop_timestamp: SystemTime::now(),
        });
    }

    /// 統計チャネルが満杯でも、制御コマンドは別チャネルなので送れる
    #[test]
    fn control_send_succeeds_while_stats_channel_is_full() {
        let (control_tx, mut control_rx) = mpsc::unbounded_channel::<WriteCommand>();
        let (stats_tx, _stats_rx) = mpsc::channel::<StatsSample>(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let client = ParquetClient {
            control: Some(control_tx),
            stats: Some(stats_tx),
            dropped_count: Arc::clone(&dropped),
        };
        client.try_send_stats(StatsSample::empty(0, 0));
        client.try_send_stats(StatsSample::empty(0, 1));
        assert_eq!(
            dropped.load(Ordering::Relaxed),
            1,
            "満杯で捨てる単位はサンプル 1 つであること"
        );
        client.send_control(WriteCommand::InsertZakuroStop {
            stop_timestamp: SystemTime::UNIX_EPOCH,
        });
        assert!(
            control_rx.try_recv().is_ok(),
            "統計チャネルが満杯でも制御コマンドは届くこと"
        );
    }

    /// 同じ接続のサンプルを 2 つ渡すと、後の方だけが残る
    #[test]
    fn absorb_sample_keeps_the_latest_per_connection() {
        let mut pending = HashMap::new();
        let sample_a = inbound_sample(0, 1, 10);
        let sample_b = inbound_sample(0, 1, 77);
        let sample_c = inbound_sample(0, 2, 5);
        assert!(
            !absorb_sample(&mut pending, sample_a),
            "初回の挿入は置き換えではないこと"
        );
        assert!(
            absorb_sample(&mut pending, sample_b),
            "同じ接続の 2 回目は置き換えであること"
        );
        assert!(
            !absorb_sample(&mut pending, sample_c),
            "別の接続は置き換えではないこと"
        );
        assert_eq!(pending.len(), 2, "接続 2 本分が残ること");
        let kept = pending.get(&(0, 1)).expect("接続 (0, 1) が残ること");
        assert_eq!(
            kept.inbound[0].packets_received,
            Some(77),
            "残るのは後から入れたサンプルであること"
        );
    }

    /// `InsertZakuroRow::stop` は起動情報を NULL にした stop 行を作る
    #[test]
    fn zakuro_stop_row_has_only_kind_and_timestamp() {
        let row = InsertZakuroRow::stop(SystemTime::UNIX_EPOCH);
        assert_eq!(row.kind, "stop", "kind は stop であること");
        assert!(
            row.version.is_none(),
            "stop 行の version は NULL であること"
        );
        assert!(
            row.config_json.is_none(),
            "stop 行の config_json は NULL であること"
        );
        assert!(
            row.timestamp == SystemTime::UNIX_EPOCH,
            "stop 行の timestamp は終了時刻であること"
        );
    }

    /// 複数接続の統計行がバッチとして全部残ることと、共通列が埋まることを確認する
    #[test]
    fn flush_writes_appends_every_connection() {
        let (_dir, mut engine, store, tables) = setup_engine();
        let mut pending = HashMap::new();
        absorb_sample(&mut pending, inbound_sample(0, 1, 10));
        absorb_sample(&mut pending, inbound_sample(0, 2, 20));
        absorb_sample(&mut pending, inbound_sample(0, 1, 30));
        let dropped = Arc::new(AtomicU64::new(0));
        flush_writes(&mut engine, &store, &tables, &[], pending, 0, &dropped)
            .expect("フラッシュが成功すること");
        let root = store.root().to_path_buf();
        let mut packets = read_i64_values(&root, "rtc_stats_inbound_rtp", "packets_received");
        packets.sort();
        assert_eq!(
            packets,
            vec![Some(20), Some(30)],
            "置き換え後の 2 接続ぶんだけ書かれ、同じ接続は最新サンプルだけが書かれること"
        );
        let connections = read_string_values(&root, "rtc_stats_inbound_rtp", "connection_id");
        assert!(
            connections.contains(&Some("c-0-1".to_string())),
            "共通列 connection_id が記録されること"
        );
        // pk 列は持たない (Parquet では行番号で代替する)
        let first_segment = list_segment_files(&root, "rtc_stats_inbound_rtp")
            .first()
            .expect("inbound テーブルのセグメントがあること")
            .clone();
        let bytes = std::fs::read(first_segment).expect("セグメントを読めること");
        let reader = ParquetReader::new(&bytes).expect("Parquet として読めること");
        assert!(
            reader
                .schema()
                .fields()
                .iter()
                .all(|field| field.name() != "pk"),
            "pk 列は Parquet では不要であること"
        );
        // コミット済みなので公開済みのセグメントがエンジンに記録されている
        assert_eq!(
            engine
                .segments()
                .iter()
                .filter(|segment| segment.table == "rtc_stats_inbound_rtp")
                .count(),
            1,
            "inbound テーブルにセグメントが 1 つ公開されていること"
        );
    }

    /// writer ループは、溜まった同一接続のサンプルを最新だけ書く
    #[test]
    fn writer_run_loop_coalesces_queued_samples() {
        let (_dir, engine, store, tables) = setup_engine();
        let (control_tx, control_rx) = mpsc::unbounded_channel::<WriteCommand>();
        let (stats_tx, stats_rx) = mpsc::channel::<StatsSample>(8);
        stats_tx
            .try_send(inbound_sample(0, 1, 10))
            .expect("1 つ目のサンプルを送れること");
        stats_tx
            .try_send(inbound_sample(0, 1, 77))
            .expect("2 つ目のサンプルを送れること");
        drop(stats_tx);
        drop(control_tx);
        let rt = tokio::runtime::Runtime::new().expect("runtime を作成できること");
        rt.block_on(async {
            writer_run_loop(
                engine,
                store,
                tables,
                control_rx,
                stats_rx,
                Arc::new(AtomicU64::new(0)),
                Instant::now(),
            )
            .await;
        });
        let packets = read_i64_values(_dir.path(), "rtc_stats_inbound_rtp", "packets_received");
        assert_eq!(
            packets,
            vec![Some(77)],
            "同一接続のキューは 1 行に畳まれ、残るのは後からキューしたサンプルであること"
        );
    }

    /// zakuro テーブルに start 行と stop 行が書かれること
    #[test]
    fn flush_writes_writes_start_and_stop_rows() {
        let (_dir, mut engine, store, tables) = setup_engine();
        let start = WriteCommand::InsertZakuro(Box::new(InsertZakuroRow {
            kind: "start",
            version: Some("test-version".to_string()),
            sora_sdk_version: None,
            webrtc_version: None,
            openh264_version: None,
            environment: Some("macos/aarch64".to_string()),
            config_mode: Some("ARGS".to_string()),
            config_json: Some(r#"{"a":1}"#.to_string()),
            timestamp: SystemTime::UNIX_EPOCH,
        }));
        let stop = WriteCommand::InsertZakuroStop {
            stop_timestamp: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(30),
        };
        let dropped = Arc::new(AtomicU64::new(0));
        flush_writes(
            &mut engine,
            &store,
            &tables,
            &[start],
            HashMap::new(),
            0,
            &dropped,
        )
        .expect("start 行のフラッシュが成功すること");
        flush_writes(
            &mut engine,
            &store,
            &tables,
            &[stop],
            HashMap::new(),
            0,
            &dropped,
        )
        .expect("stop 行のフラッシュが成功すること");
        let root = store.root().to_path_buf();
        let kinds = read_string_values(&root, "zakuro", "kind");
        assert_eq!(
            kinds,
            vec![Some("start".to_string()), Some("stop".to_string())],
            "start 行と stop 行が追記されること"
        );
        let versions = read_string_values(&root, "zakuro", "version");
        assert_eq!(
            versions,
            vec![Some("test-version".to_string()), None],
            "stop 行の起動情報は NULL であること"
        );
    }

    /// 統計サンプルを作るテスト用ヘルパー
    fn inbound_sample(instance_id: u32, vc_id: u32, packets: i64) -> StatsSample {
        let stats = format!(
            r#"[{{"type":"inbound-rtp","id":"I1","timestamp":1.0,"ssrc":1,"kind":"video","packetsReceived":{packets}}}]"#
        );
        let ids = ConnectionIds {
            connection_id: format!("c-{instance_id}-{vc_id}"),
            session_id: "s".into(),
        };
        parse_rtc_stats(
            instance_id,
            vc_id,
            "ch",
            &ids,
            &stats,
            SystemTime::UNIX_EPOCH,
        )
        .sample
    }
}
