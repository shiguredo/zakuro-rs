//! MOQ 負荷試験の集計を Ake の Parquet ストアへ書き出す。
//!
//! セッション中は 1 秒ごとに集計行を writer へ送り、writer が Ake へ追記する。
//! Ake の I/O は専用スレッドで行い、負荷中の tokio タスクを止めない。
//! writer は 10 秒分または 1024 行をまとめて書き、終了時にも必ずフラッシュする。

use std::fs::{self, File, OpenOptions};
use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ake::action::Action;
use ake::config::EngineConfig;
use ake::engine::Engine;
use ake::event::{Event, FileEntry};
use ake::id::TableId;
use ake::notification::Notification;
use ake::parquet::column::{Column, ColumnBatch};
use ake::parquet::schema::{DataType, Field, Schema};

use crate::error::{ErrorMessage, Result};

/// Ake へまとめて書く間隔
const AKE_BATCH_INTERVAL: Duration = Duration::from_secs(10);

/// 1 回の Ake 書き込みで保持する行数の上限
///
/// 10 秒分を待つ間に channel が詰まり続けても、メモリ使用量を有界にする。
const AKE_BATCH_MAX_ROWS: usize = 1024;

/// セッション終了時の購読集計
#[derive(Debug, Clone)]
pub(crate) struct SessionSummary {
    /// インスタンス ID
    pub(crate) instance_id: u32,
    /// 仮想クライアント ID
    pub(crate) vc_id: u32,
    /// Full Track Name
    pub(crate) track: String,
    /// 受信した Object 数
    pub(crate) received_objects: u64,
    /// 受信した payload の合計バイト数
    pub(crate) received_bytes: u64,
    /// payload 不一致数
    pub(crate) payload_mismatches: u64,
    /// 遅延サンプル数
    pub(crate) latency_count: u64,
    /// p50 遅延 (マイクロ秒)
    pub(crate) latency_p50_us: u64,
    /// p95 遅延 (マイクロ秒)
    pub(crate) latency_p95_us: u64,
    /// p99 遅延 (マイクロ秒)
    pub(crate) latency_p99_us: u64,
    /// 最大遅延 (マイクロ秒)
    pub(crate) latency_max_us: u64,
    /// 記録時刻
    pub(crate) recorded_at: SystemTime,
}

/// Ake writer へ送るコマンド
enum WriterCommand {
    /// 集計行を追加する
    Row(SessionSummary),
    /// 残りを書き出して終了する
    Shutdown,
}

/// セッションから Ake writer へ行を送るハンドル
#[derive(Clone)]
pub(crate) struct AkeClient {
    sender: SyncSender<WriterCommand>,
}

impl AkeClient {
    /// 集計行を送る
    ///
    /// channel が満杯ならその行を捨てる。負荷中のタスクを Ake の I/O で
    /// 待たせないことを優先する。
    pub(crate) fn try_send(&self, summary: SessionSummary) {
        if let Err(error) = self.sender.try_send(WriterCommand::Row(summary)) {
            tracing::warn!("Ake writer channel is full or closed: {error}");
        }
    }
}

/// Ake ストアのルート
#[derive(Debug, Clone)]
struct FileStore {
    root: PathBuf,
}

impl FileStore {
    /// ルートを指定して作る
    fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// エンジンが依頼するファイル I/O をすべて実行する
    fn run(&self, engine: &mut Engine) -> Result<()> {
        while let Some(action) = engine.poll_action() {
            let event = self.execute(action);
            engine.handle_event(event).map_err(|error| {
                ErrorMessage::new(format!("Ake の I/O イベント処理に失敗しました: {error}"))
            })?;
        }
        Ok(())
    }

    /// 1 つの I/O 操作を実行する
    fn execute(&self, action: Action) -> Event {
        let operation = action.operation();
        match action {
            Action::List { .. } => {
                let mut entries = Vec::new();
                self.walk("", "", &mut entries);
                Event::Listed { operation, entries }
            }
            Action::Create { path, .. } => match self.create(&path) {
                Ok(()) => Event::IoCompleted { operation },
                Err(error) => {
                    tracing::warn!("Ake create failed: path={path:?} error={error}");
                    Event::IoFailed { operation }
                }
            },
            Action::Write { path, bytes, .. } => match self.append(&path, &bytes) {
                Ok(()) => Event::IoCompleted { operation },
                Err(error) => {
                    tracing::warn!(
                        "Ake write failed: path={path:?} bytes={} error={error}",
                        bytes.len()
                    );
                    Event::IoFailed { operation }
                }
            },
            Action::Sync { .. } => {
                // 負荷試験の集計では fsync のコストを支払わない
                Event::IoCompleted { operation }
            }
            Action::Rename { from, to, .. } => match self.rename(&from, &to) {
                Ok(()) => Event::IoCompleted { operation },
                Err(error) => {
                    tracing::warn!("Ake rename failed: from={from:?} to={to:?} error={error}");
                    Event::IoFailed { operation }
                }
            },
            Action::Read { path, .. } => match fs::read(self.resolve(&path)) {
                Ok(bytes) => Event::ReadCompleted { operation, bytes },
                Err(error) => {
                    tracing::warn!("Ake read failed: path={path:?} error={error}");
                    Event::IoFailed { operation }
                }
            },
            Action::Delete { path, .. } => {
                match fs::remove_file(self.resolve(&path)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        tracing::warn!("Ake delete failed: path={path:?} error={error}");
                        return Event::IoFailed { operation };
                    }
                }
                Event::IoCompleted { operation }
            }
            Action::DeleteDirectory { path, .. } => {
                match fs::remove_dir_all(self.resolve(&path)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        tracing::warn!("Ake delete directory failed: path={path:?} error={error}");
                        return Event::IoFailed { operation };
                    }
                }
                Event::IoCompleted { operation }
            }
        }
    }

    /// ルートからの相対パスを解決する
    fn resolve(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    /// ファイルを再帰的に列挙する
    fn walk(&self, dir: &str, prefix: &str, entries: &mut Vec<FileEntry>) {
        let dir_path = if dir.is_empty() {
            self.root.clone()
        } else {
            self.resolve(dir)
        };
        let read_dir = match fs::read_dir(&dir_path) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                tracing::warn!("Ake list failed: dir={dir:?} error={error}");
                return;
            }
        };
        for entry in read_dir {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!("Ake list entry failed: error={error}");
                    continue;
                }
            };
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    tracing::warn!("Ake list metadata failed: error={error}");
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if metadata.is_dir() {
                self.walk(&relative, &relative, entries);
            } else {
                entries.push(FileEntry {
                    path: relative,
                    size: metadata.len(),
                });
            }
        }
    }

    /// 空のファイルを作る
    fn create(&self, path: &str) -> std::io::Result<()> {
        let path = self.resolve(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        File::create(path)?;
        Ok(())
    }

    /// ファイルへ追記する
    fn append(&self, path: &str, bytes: &[u8]) -> std::io::Result<()> {
        let path = self.resolve(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().append(true).create(true).open(path)?;
        file.write_all(bytes)
    }

    /// ファイルをリネームする
    fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        let to_path = self.resolve(to);
        if let Some(parent) = to_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(self.resolve(from), to_path)
    }
}

/// Ake のテーブルスキーマ
fn schema() -> Result<Schema> {
    let fields = vec![
        Field::new("instance_id", DataType::Int32),
        Field::new("vc_id", DataType::Int32),
        Field::new("track", DataType::String),
        Field::new("received_objects", DataType::Int64),
        Field::new("received_bytes", DataType::Int64),
        Field::new("payload_mismatches", DataType::Int64),
        Field::new("latency_count", DataType::Int64),
        Field::new("latency_p50_us", DataType::Int64),
        Field::new("latency_p95_us", DataType::Int64),
        Field::new("latency_p99_us", DataType::Int64),
        Field::new("latency_max_us", DataType::Int64),
        Field::new("recorded_at", DataType::Timestamp),
    ];
    Schema::new(fields).map_err(|error| {
        ErrorMessage::new(format!("Ake のスキーマ作成に失敗しました: {error}")).into()
    })
}

/// 集計行のバッチを作る
fn batch(summaries: &[SessionSummary]) -> Result<ColumnBatch> {
    let mut instance_ids = Vec::with_capacity(summaries.len());
    let mut vc_ids = Vec::with_capacity(summaries.len());
    let mut tracks = Vec::with_capacity(summaries.len());
    let mut received_objects = Vec::with_capacity(summaries.len());
    let mut received_bytes = Vec::with_capacity(summaries.len());
    let mut payload_mismatches = Vec::with_capacity(summaries.len());
    let mut latency_counts = Vec::with_capacity(summaries.len());
    let mut latency_p50 = Vec::with_capacity(summaries.len());
    let mut latency_p95 = Vec::with_capacity(summaries.len());
    let mut latency_p99 = Vec::with_capacity(summaries.len());
    let mut latency_max = Vec::with_capacity(summaries.len());
    let mut recorded_at = Vec::with_capacity(summaries.len());
    for summary in summaries {
        instance_ids.push(i32::try_from(summary.instance_id).unwrap_or(i32::MAX));
        vc_ids.push(i32::try_from(summary.vc_id).unwrap_or(i32::MAX));
        tracks.push(summary.track.clone());
        received_objects.push(i64::try_from(summary.received_objects).unwrap_or(i64::MAX));
        received_bytes.push(i64::try_from(summary.received_bytes).unwrap_or(i64::MAX));
        payload_mismatches.push(i64::try_from(summary.payload_mismatches).unwrap_or(i64::MAX));
        latency_counts.push(i64::try_from(summary.latency_count).unwrap_or(i64::MAX));
        latency_p50.push(i64::try_from(summary.latency_p50_us).unwrap_or(i64::MAX));
        latency_p95.push(i64::try_from(summary.latency_p95_us).unwrap_or(i64::MAX));
        latency_p99.push(i64::try_from(summary.latency_p99_us).unwrap_or(i64::MAX));
        latency_max.push(i64::try_from(summary.latency_max_us).unwrap_or(i64::MAX));
        recorded_at.push(timestamp_micros(summary.recorded_at));
    }
    ColumnBatch::new(vec![
        Column::int32(instance_ids),
        Column::int32(vc_ids),
        Column::string(tracks),
        Column::int64(received_objects),
        Column::int64(received_bytes),
        Column::int64(payload_mismatches),
        Column::int64(latency_counts),
        Column::int64(latency_p50),
        Column::int64(latency_p95),
        Column::int64(latency_p99),
        Column::int64(latency_max),
        Column::timestamp(recorded_at),
    ])
    .map_err(|error| ErrorMessage::new(format!("Ake のカラム作成に失敗しました: {error}")).into())
}

/// Ake writer のライフサイクル
pub(crate) struct AkeWriter {
    sender: Option<SyncSender<WriterCommand>>,
    join: Option<JoinHandle<Result<()>>>,
}

impl AkeWriter {
    /// writer スレッドを起動し、Ake エンジンの初期化完了を待つ
    pub(crate) fn start(root: &Path) -> Result<Self> {
        let root = root.to_path_buf();
        let (sender, receiver) = mpsc::sync_channel::<WriterCommand>(4096);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
        let join = std::thread::Builder::new()
            .name("zakuro-moq-ake".to_string())
            .spawn(move || writer_loop(root, receiver, ready_tx))
            .map_err(|error| {
                ErrorMessage::new(format!("Ake writer スレッドを起動できません: {error}"))
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                sender: Some(sender),
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err(ErrorMessage::new("Ake writer の初期化結果を受信できませんでした").into())
            }
        }
    }

    /// セッションへ渡すハンドルを返す
    pub(crate) fn client(&self) -> AkeClient {
        AkeClient {
            sender: self
                .sender
                .as_ref()
                .expect("AkeWriter::start が成功した時点で sender は存在する")
                .clone(),
        }
    }

    /// 残りの行を書き出して writer を終了する
    pub(crate) fn finish(mut self) -> Result<()> {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(WriterCommand::Shutdown);
        }
        if let Some(join) = self.join.take() {
            match join.join() {
                Ok(result) => result,
                Err(_) => Err(ErrorMessage::new("Ake writer スレッドが panic しました").into()),
            }
        } else {
            Ok(())
        }
    }
}

/// writer スレッド本体
fn writer_loop(
    root: PathBuf,
    receiver: Receiver<WriterCommand>,
    ready_tx: mpsc::Sender<Result<()>>,
) -> Result<()> {
    let (mut engine, store, table) = match init_engine(&root) {
        Ok(value) => {
            let _ = ready_tx.send(Ok(()));
            value
        }
        Err(error) => {
            let _ = ready_tx.send(Err(error));
            return Ok(());
        }
    };
    let mut rows = Vec::new();
    let mut last_flush = Instant::now();
    loop {
        let remaining = AKE_BATCH_INTERVAL.saturating_sub(last_flush.elapsed());
        match receiver.recv_timeout(remaining) {
            Ok(WriterCommand::Row(row)) => {
                rows.push(row);
                if rows.len() >= AKE_BATCH_MAX_ROWS || last_flush.elapsed() >= AKE_BATCH_INTERVAL {
                    flush_rows(&mut engine, &store, table, &mut rows)?;
                    last_flush = Instant::now();
                }
            }
            Ok(WriterCommand::Shutdown) => {
                flush_rows(&mut engine, &store, table, &mut rows)?;
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                flush_rows(&mut engine, &store, table, &mut rows)?;
                last_flush = Instant::now();
            }
            Err(RecvTimeoutError::Disconnected) => {
                flush_rows(&mut engine, &store, table, &mut rows)?;
                break;
            }
        }
    }
    Ok(())
}

/// Ake エンジンを起動してテーブルを作る
fn init_engine(root: &Path) -> Result<(Engine, FileStore, TableId)> {
    fs::create_dir_all(root).map_err(|error| {
        ErrorMessage::new(format!("Ake の出力ディレクトリを作成できません: {error}"))
    })?;
    let store = FileStore::new(root.to_path_buf());
    let mut engine_config = EngineConfig::new();
    engine_config.initial_wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default();
    let mut engine = Engine::new(engine_config)
        .map_err(|error| ErrorMessage::new(format!("Ake エンジンを起動できません: {error}")))?;
    store.run(&mut engine)?;
    let mut ready = false;
    while let Some(notification) = engine.poll_notification() {
        match notification {
            Notification::Ready { .. } => ready = true,
            Notification::RecoveryFailed { reason } => {
                return Err(
                    ErrorMessage::new(format!("Ake ストアを復旧できません: {reason}")).into(),
                );
            }
            _ => {}
        }
    }
    if !ready {
        return Err(ErrorMessage::new("Ake エンジンが Ready になりませんでした").into());
    }
    let table: TableId = engine
        .create_table("moq_session", schema()?)
        .map_err(|error| ErrorMessage::new(format!("Ake テーブルを作成できません: {error}")))?;
    Ok((engine, store, table))
}

/// 溜めた行を Ake へ追加してコミットする
fn flush_rows(
    engine: &mut Engine,
    store: &FileStore,
    table: TableId,
    rows: &mut Vec<SessionSummary>,
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let count = rows.len();
    let batch = batch(rows)?;
    engine
        .append(table, &batch, 0)
        .map_err(|error| ErrorMessage::new(format!("Ake に行を追加できません: {error}")))?;
    engine
        .commit()
        .map_err(|error| ErrorMessage::new(format!("Ake をコミットできません: {error}")))?;
    store.run(engine)?;
    rows.clear();
    tracing::debug!("Ake wrote session-summaries={count}");
    Ok(())
}

/// SystemTime を UNIX エポックからのマイクロ秒へ変換する
fn timestamp_micros(value: SystemTime) -> i64 {
    value
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_micros() as i64)
        .unwrap_or_default()
}
