//! ake エンジンの I/O 操作をローカルのファイルシステムで実行する
//!
//! ake は Sans I/O で、[`ake::action::Action`] を `poll_action` で取り出し、
//! 実行結果を [`ake::event::Event`] で返すことを要求する。このモジュールは
//! その呼び出し側の役割を担う。
//!
//! writer は `spawn_blocking` の OS スレッド内で動くため、同期 I/O をそのまま使う。

use std::fs::{self, File, OpenOptions};
use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};

use ake::action::Action;
use ake::engine::Engine;
use ake::event::{Event, FileEntry};
use shiguredo_webrtc::rtc_log_warning;

use crate::error::{AppError, ErrorMessage};

/// Parquet ストアのルートディレクトリ
///
/// ake が依頼するパスはすべて、このルートからの相対パス (`/` 区切り) である。
#[derive(Debug, Clone)]
pub(crate) struct FileStore {
    root: PathBuf,
}

impl FileStore {
    /// ストアのルートディレクトリを指定して作る
    ///
    /// ルートが存在しなくてもよい。書き込み時にディレクトリを作る。
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// ルートからの相対パス (`/` 区切り) を、ファイルシステム上のパスへ変換する
    fn resolve(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    /// エンジンが依頼する I/O を、依頼がなくなるまで全部実行する
    ///
    /// 1 つの操作でも失敗した場合はエラーを返す (エンジン自体は
    /// `Event::IoFailed` を受け取ることで破棄や復旧を進めるが、
    /// ここでは呼び出し側に失敗を伝える)。
    pub(crate) fn run(&self, engine: &mut Engine) -> Result<(), AppError> {
        while let Some(action) = engine.poll_action() {
            let event = self.execute(action);
            engine
                .handle_event(event)
                .map_err(|error| AppError::Message(ErrorMessage::new(format!("{error}"))))?;
        }
        Ok(())
    }

    /// 1 つの I/O 操作を実行して、結果のイベントを返す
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
                    rtc_log_warning!("[parquet] create failed: path={path:?}, error={error}");
                    Event::IoFailed { operation }
                }
            },
            Action::Write { path, bytes, .. } => match self.append(&path, &bytes) {
                Ok(()) => Event::IoCompleted { operation },
                Err(error) => {
                    rtc_log_warning!(
                        "[parquet] write failed: path={path:?}, bytes={}, error={error}",
                        bytes.len()
                    );
                    Event::IoFailed { operation }
                }
            },
            Action::Sync { .. } => {
                // fsync は行わない。プロセスが異常終了しても OS バッファに残り、
                // マシンの電源断でのみ失われる。負荷試験の統計ではこの永続性で十分であり、
                // fsync のコストは統計書き込みのレイテンシに乗せない。
                Event::IoCompleted { operation }
            }
            Action::Rename { from, to, .. } => match self.rename(&from, &to) {
                Ok(()) => Event::IoCompleted { operation },
                Err(error) => {
                    rtc_log_warning!(
                        "[parquet] rename failed: from={from:?}, to={to:?}, error={error}"
                    );
                    Event::IoFailed { operation }
                }
            },
            Action::Read { path, .. } => match fs::read(self.resolve(&path)) {
                Ok(bytes) => Event::ReadCompleted { operation, bytes },
                Err(error) => {
                    rtc_log_warning!("[parquet] read failed: path={path:?}, error={error}");
                    Event::IoFailed { operation }
                }
            },
            Action::Delete { path, .. } => {
                // 対象が存在しない場合は成功として扱ってよい (ake の仕様)
                match fs::remove_file(self.resolve(&path)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        rtc_log_warning!("[parquet] delete failed: path={path:?}, error={error}");
                        return Event::IoFailed { operation };
                    }
                }
                Event::IoCompleted { operation }
            }
            Action::DeleteDirectory { path, .. } => {
                // 期限切れのパーティションを削除する。ファイルの削除と同じく、
                // 対象が存在しない場合は成功として扱ってよい (ake の仕様)。
                match fs::remove_dir_all(self.resolve(&path)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        rtc_log_warning!(
                            "[parquet] delete directory failed: path={path:?}, error={error}"
                        );
                        return Event::IoFailed { operation };
                    }
                }
                Event::IoCompleted { operation }
            }
        }
    }

    /// ストアの下にあるすべてのファイルを再帰的に列挙する
    ///
    /// ルートが存在しない場合は空の結果を返す (初回起動時)。
    /// パスは区切り文字を `/` に統一する (Windows でも ake の形式に合わせる)。
    fn walk(&self, dir: &str, prefix: &str, entries: &mut Vec<FileEntry>) {
        let dir_path = if dir.is_empty() {
            self.root.clone()
        } else {
            self.resolve(dir)
        };
        let read_dir = match fs::read_dir(&dir_path) {
            Ok(read_dir) => read_dir,
            // ルートやサブディレクトリが無い場所は、ファイルが無いのと同じ
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                rtc_log_warning!("[parquet] list failed: dir={dir:?}, error={error}");
                return;
            }
        };
        for entry in read_dir {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    rtc_log_warning!("[parquet] list entry failed: error={error}");
                    continue;
                }
            };
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    rtc_log_warning!("[parquet] list metadata failed: error={error}");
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

    /// 空のファイルを作る (既に存在する場合は中身を空にする)
    fn create(&self, path: &str) -> std::io::Result<()> {
        let file_path = self.resolve(path);
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        File::create(file_path)?;
        Ok(())
    }

    /// ファイルの末尾に追記する
    ///
    /// ake は offset が常に「書き込み前のファイルサイズ」と等しいことを保証するため、
    /// 追記モードで開くだけで末尾に書ける。
    fn append(&self, path: &str, bytes: &[u8]) -> std::io::Result<()> {
        let file_path = self.resolve(path);
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(file_path)?;
        file.write_all(bytes)
    }

    /// ファイルの名前を変える
    fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        let to_path = self.resolve(to);
        if let Some(parent) = to_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(self.resolve(from), to_path)
    }
}

/// ストアのルートパスを返す
impl FileStore {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}
