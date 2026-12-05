# 変更履歴

## develop

- [CHANGE] CLI 引数 `--fake-video-capture` を `--input-y4m` にリネームする
  - @voluntas
- [CHANGE] 統計情報の出力を DuckDB ファイルから ake を使った Parquet ストアへ変更する (CLI 引数を `--parquet-output-dir` / `--parquet-interval` / `--no-parquet-output` にリネーム。セグメントは `tables/<テーブル名>/partition_ms=<幅>/partition_start_ms=<開始時刻>/` の下に生成し、`pk` 列とシーケンス、インデックスを廃止する。`zakuro` テーブルは追記専用のため `kind` 列を持つ start / stop の 2 行で記録する)
  - @voluntas
- [ADD] Parquet ストア (ake) への統計情報出力 (`--parquet-output-dir` / `--parquet-interval` / `--no-parquet-output`) に対応する
  - @voluntas
- [ADD] CLI 引数 `--input-wav` で WAV ファイル (PCM 16bit) を音声入力としてループ再生できるようにする
  - @voluntas
- [ADD] 複数 Zakuro インスタンス起動 (JSONC `instances` 配列と `--instance-hatch-rate`) に対応する
  - @voluntas
- [ADD] HTTP API サーバー (`--http-host` / `--http-port` / ヘルスチェック GET /.ok / JSON-RPC 2.0 POST /rpc / GetVersion) に対応する
  - @voluntas
- [ADD] JSONC 設定ファイル (`--config`) によるインスタンス・テンプレート設定に対応する
  - @voluntas
- [ADD] フェイク映像生成 (Raden デジタル時計 / 砂嵐 `--sandstorm`) に対応する
  - @voluntas
- [ADD] Y4M 動画ファイル入力 (`--input-y4m`) / MP4 パススルー送信 (`--input-mp4`) / 実デバイスキャプチャ (`--video-input-device`) に対応する
  - @voluntas
- [ADD] DataChannel メッセージング (`--sora-data-channels`) / シナリオ機能 (`--scenario reconnect`) に対応する
  - @voluntas
- [ADD] シナリオ操作 Reconnect (再接続) に対応し、reconnect シナリオを Reconnect → [Sleep] × 9 → ループ の構造へ書き換える
  - @voluntas
- [ADD] OpenH264 エンコード (`--openh264`) / NopVideoDecoder (受信映像廃棄) に対応する
  - @voluntas
- [ADD] 映像コーデック指定 (VP8/VP9/AV1/H264/H265) / 解像度 / フレームレート / ビットレート指定に対応する
  - @voluntas
- [ADD] mTLS (`--client-cert` / `--client-key`) / 証明書検証スキップ (`--insecure`) に対応する
  - @voluntas
- [ADD] サイマルキャスト / スポットライト / リトライロジック / Duration / repeat-interval に対応する
  - @voluntas
- [ADD] 統計書き込み層の整合性を改善する (連続エラー停止 / CancellationToken / send エラー検知 / 接続ごとのサンプルの畳み込み)
  - @voluntas
- [ADD] 引数パースのバリデーションを改善する (空配列検出 / 次トークン検証 / 排他チェック / 環境変数置換エラー)
  - @voluntas
- [ADD] 統計に peer-connection、media-playout、証明書 fingerprint、transport の暗号情報を追加する
  - @voluntas
- [ADD] 統計に transport と candidate-pair の時系列、ICE 候補の初回記録を追加する
  - @voluntas
- [FIX] 統計がチャネル満杯で一部の接続に偏って欠けるのを、制御コマンドの分離とテーブルごとのバッチ追加で残すようにする
  - @voluntas
- [FIX] `--input-y4m` で Y4M ファイルを指定しても映像が再生されないバグを修正する
  - @voluntas
- [FIX] FFI 境界越えの Mutex poison による未定義動作リスクを除去する
  - @voluntas
- [FIX] random_range 関数の整数オーバーフローとゼロ除算の潜在バグを修正する
  - @voluntas
- [FIX] Cargo.toml のプロジェクトメタデータと CI 設定の誤りを修正する
  - @voluntas

### misc

- [UPDATE] 依存クレートをアップデートする (ake 2026.1.0-canary.1 / shiguredo_video_device 2026.2 / jiff / tokio / tokio-stream / tokio-util)
  - @voluntas
- [UPDATE] y4m_reader / wav_reader のエラーメッセージを日本語に統一する
  - @voluntas
- [UPDATE] Ctrl+C グレースフルシャットダウン / 統計収集・定期レポート / フェイク音声ビープ音生成
  - @voluntas
