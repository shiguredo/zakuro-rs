# zakuro-rs Parquet ストア (ake) ドキュメント

zakuro-rs は WebRTC の統計情報を、[ake](https://crates.io/crates/ake) (Sans I/O 追記専用ストレージエンジン) を通じて Apache Parquet のファイルとして保存します。

## ファイル生成

- ストアのルートは `--parquet-output-dir <DIR>` で指定します (デフォルトはカレントディレクトリ)
- セグメントはストアのルートの下に `tables/<テーブル名>/partition_ms=<幅>/partition_start_ms=<開始時刻>/<連番>.parquet` の形で公開されます
- パーティションの幅は既定で 1 時間 (3600000 ミリ秒) です。開始時刻は UTC のエポックミリ秒で、幅の倍数になります
- パーティションは実行をまたいで共有されます。同じストアへ複数回起動した試験のセグメントは同じパーティションに集まり、連番は既存の続きから振られます
- 同じ出力ディレクトリへの同時実行は想定していません。同時に走らせる場合は実行ごとに別のディレクトリを指定してください
- 以前のセッションディレクトリ形式 (`tables/<テーブル名>/<セッション名>/`) のストアは開けません。ake が旧レイアウトとして復旧を拒否するため、新しいディレクトリを指定してください
- `--parquet-interval <SEC>` で統計の書き込み間隔を指定します (デフォルトは 1.0 秒)
- `--no-parquet-output` で Parquet 出力を無効化できます
- 途中でプロセスが終わっても、確定済みのセグメント (`.parquet` で終わるファイル) は常に完全な Parquet ファイルです。書き込み中の `.tmp` ファイルは次回起動時に削除されます

## 書き込み

- 起動情報、シナリオ、`connection`、`connection_lifecycle`、`rtc_stats_codec`、ICE 候補は制御コマンドとして送り、統計の書き込みが遅れても欠落しません
- `rtc_stats_codec` と ICE 候補は接続ごとに同じ内容が続くため、最初の 1 回だけ書きます (書き込み側の重複排除。UNIQUE 制約は Parquet に無いため、パース時に識別子の集合で行う)
- それ以外の RTC 統計は、接続 1 本の `get_stats` 1 回を 1 サンプルとしてまとめ、テーブルごとのカラム単位バッチにして ake エンジンへ追加します
- writer が追いつかない間に同じ接続のサンプルが複数溜まった場合は、最新の 1 回だけを残します。特定の接続の時系列だけが残ることはありません
- サンプル用チャネルの容量を超えた tick は、その接続のその 1 回ぶんを捨てます。ログは `[parquet] dropped stats samples` です
- 30 秒ごとに `[parquet] wrote samples=... rows=... dropped_total=...` を出します
- 収集間隔が設定の 2 倍を超えて空いた接続は `[parquet] stats collection gap` を出します
- ake は 5 秒ごとに Row Group を書き出し、セグメントをローテーションします。 zakuro は各フラッシュ後にコミットするため、確定していないセグメントの行は基本ありません
- 小さなセグメントがたまると、ake が自動でコンパクションします (12 セグメントごと)。`[parquet] compaction completed` が出ます
- writer は 1 つの OS スレッド内で ake エンジンとエンジンが依頼するファイル I/O の両方を実行します (ake は 1 ストアに対して 1 エンジンまで)

## テーブル一覧

- `zakuro` - Zakuro 起動情報 (start 行と stop 行の 2 行)
- `zakuro_scenario` - 各インスタンスのシナリオ設定
- `connection` - 接続情報 (各 Sora connection 1 行)
- `connection_lifecycle` - 接続 1 本のライフサイクル (接続終了時に 1 行)
- `rtc_stats_codec` - コーデック統計
- `rtc_stats_inbound_rtp` - 受信 RTP ストリーム統計
- `rtc_stats_outbound_rtp` - 送信 RTP ストリーム統計
- `rtc_stats_media_source` - メディアソース統計
- `rtc_stats_remote_inbound_rtp` - リモート受信 RTP 統計
- `rtc_stats_remote_outbound_rtp` - リモート送信 RTP 統計
- `rtc_stats_data_channel` - データチャネル統計
- `rtc_stats_transport` - トランスポート統計 (選択中の candidate pair、DTLS 状態、送受信バイト)
- `rtc_stats_candidate_pair` - ICE candidate pair 統計 (RTT、可用帯域、nominated)
- `rtc_stats_local_candidate` - ローカル ICE 候補 (接続ごとに 1 回)
- `rtc_stats_remote_candidate` - リモート ICE 候補 (接続ごとに 1 回)
- `rtc_stats_peer_connection` - PeerConnection 統計 (DataChannel の開閉数)
- `rtc_stats_media_playout` - 音声再生統計
- `rtc_stats_certificate` - DTLS 証明書の fingerprint (接続ごとに 1 回。証明書本体は残さない)

## 共通列

各 `rtc_stats_*` テーブル (および `connection` テーブル) は以下の共通列を持ちます:

| 列名 | Parquet 型 | 説明 |
|------|-----------|------|
| `instance_id` | INT32 | Zakuro インスタンス ID (0 から始まる) |
| `timestamp` | INT64 (TIMESTAMP, μs) | Zakuro 側の記録時刻 (UTC) |
| `channel_id` | STRING | Sora チャネル ID |
| `session_id` | STRING | Sora セッション ID |
| `connection_id` | STRING | Sora コネクション ID |
| `rtc_timestamp` | DOUBLE | WebRTC の `RTCStats.timestamp` 相当 (ミリ秒) |
| `type` | STRING | RTCStats type |
| `id` | STRING | RTCStats id |

`pk` 列、シーケンス、インデックスは持ちません。Parquet では行の順序がファイル内で保持されるため、集計時に `ROW_NUMBER()` などで代用できます。

`zakuro` テーブルは `kind` 列 (`start` / `stop`) を持ちます。追記専用のため UPDATE が使えず、正常終了時に stop 行を追記します。panic / SIGKILL では stop 行が残りません。

`zakuro_scenario` の `sora_signaling_urls` と `zakuro` の `config_json` は VARIANT 列 (JSON) に入ります。配列や入れ子の JSON を保存するためです。

`zakuro_scenario` は Sora 版 (`zakuro`) だけが書き、`sora_*` 列には Sora への接続設定が入ります
(接続しないインスタンスでは `sora_signaling_urls` が空配列になります)。
MOQ 版 (`zakuro-moq`) は WebRTC の統計を書かず、`--ake-output-dir` を指定した場合だけ
`moq_session` テーブルへセッション集計を書き出します。

## connection_lifecycle の列

| 列名 | Parquet 型 | 説明 |
|------|-----------|------|
| `instance_id` | INT32 | Zakuro インスタンス ID |
| `vc_id` | INT32 | 仮想クライアント ID |
| `channel_id` | STRING | Sora チャネル ID |
| `role` | STRING | `sendonly` / `recvonly` / `sendrecv` |
| `connection_id` | STRING | Sora コネクション ID (未確立なら NULL) |
| `session_id` | STRING | Sora セッション ID (未確立なら NULL) |
| `attempt_started_at` | INT64 (TIMESTAMP, μs) | 接続の試行を開始した時刻 |
| `offer_received_at` | INT64 (TIMESTAMP, μs) | offer を受信した時刻 (シグナリング成立) |
| `webrtc_connected_at` | INT64 (TIMESTAMP, μs) | PeerConnection が Connected になった時刻 |
| `ice_connected_at` | INT64 (TIMESTAMP, μs) | ICE が接続済みになった時刻 |
| `ice_gathering_complete_at` | INT64 (TIMESTAMP, μs) | ICE の候補収集が完了した時刻 |
| `first_video_sent_at` | INT64 (TIMESTAMP, μs) | 映像のパケットが流れたことを最初に観測した時刻 |
| `first_video_received_at` | INT64 (TIMESTAMP, μs) | 映像のパケットが届いたことを最初に観測した時刻 |
| `first_audio_sent_at` | INT64 (TIMESTAMP, μs) | 音声のパケットが流れたことを最初に観測した時刻 |
| `first_audio_received_at` | INT64 (TIMESTAMP, μs) | 音声のパケットが届いたことを最初に観測した時刻 |
| `first_delivery_report_at` | INT64 (TIMESTAMP, μs) | SFU からのレポート (remote-inbound-rtp) を最初に観測した時刻 |
| `samples` | INT32 | 判定に使った統計サンプル数 |
| `last_media_activity_at` | INT64 (TIMESTAMP, μs) | 最後にメディアの増加を観測した時刻 |
| `max_idle_samples` | INT32 | 連続して増加が観測されなかったサンプル数の最大値 |
| `disconnected_at` | INT64 (TIMESTAMP, μs) | 接続が終了した時刻 |
| `peer_connection_state` | STRING | 最後に観測した PeerConnection の状態 |
| `ice_connection_state` | STRING | 最後に観測した ICE 接続の状態 |
| `ice_gathering_state` | STRING | 最後に観測した ICE 候補収集の状態 |
| `signaling_state` | STRING | 最後に観測したシグナリングの状態 |
| `end_reason` | STRING | 接続が終了した理由 |
| `outcome` | STRING | 接続の判定結果 (`success` / `failure` / `unjudged`) |
| `failure_reason` | STRING | 失敗理由 (成功と判定不能の場合は NULL) |
| `stalled` | BOOLEAN | メディアが止まった状態か |

## Parquet 型と DuckDB 型の対応

| Parquet 型 | DuckDB で読んだ型 |
|-----------|------------------|
| BOOLEAN | BOOLEAN |
| INT32 | INTEGER |
| INT64 | BIGINT |
| DOUBLE | DOUBLE |
| STRING | VARCHAR |
| TIMESTAMP (μs) | TIMESTAMP |
| VARIANT | JSON (DuckDB では VARCHAR / json キャストで読む) |

## DuckDB での読み方

保存したファイルは変換せずに DuckDB で読めます。パーティションをまたぐ場合はワイルドカードを使います。

```sql
SELECT kind, packets_received
FROM read_parquet('tables/rtc_stats_inbound_rtp/partition_ms=*/partition_start_ms=*/*.parquet');
```

`hive_partitioning = true` を指定すると、`partition_ms` と `partition_start_ms` が読み出し結果の列として使えます。

スキーマの違うファイルが混ざっている場合は `read_parquet(..., union_by_name = true)` を指定してください。スキーマはファイルごとに決まります。VARIANT 列は `json_extract` や `from_json` で展開します。

## サンプルクエリ

`zakuro` テーブルは start 行と stop 行に分かれるため、起動と終了の時刻は pivot で並べます:

```sql
SELECT version, config_mode,
       min_by(timestamp, kind = 'start') AS start_timestamp,
       min_by(timestamp, kind = 'stop') AS stop_timestamp
FROM read_parquet('tables/zakuro/partition_ms=*/partition_start_ms=*/*.parquet')
GROUP BY version, config_mode;
```

### instance 別接続数

```sql
SELECT instance_id, channel_id, COUNT(*) FROM read_parquet('tables/connection/partition_ms=*/partition_start_ms=*/*.parquet')
GROUP BY instance_id, channel_id;
```

### 合否の集計

```sql
SELECT outcome, failure_reason, COUNT(*) FROM read_parquet('tables/connection_lifecycle/partition_ms=*/partition_start_ms=*/*.parquet')
GROUP BY outcome, failure_reason ORDER BY COUNT(*) DESC;
```

`failure_reason` は `build-failed` / `connect-failed` / `no-media-sent` /
`no-delivery-report` / `no-media-received` / `unexpected-disconnect` のいずれかです。

### 接続の確立状況

`connection_lifecycle` の 1 行が接続 1 本に対応します。

```sql
SELECT end_reason,
       COUNT(*) AS connections,
       COUNT(offer_received_at) AS signaling_ok,
       COUNT(webrtc_connected_at) AS webrtc_ok
FROM read_parquet('tables/connection_lifecycle/partition_ms=*/partition_start_ms=*/*.parquet')
GROUP BY end_reason;
```

### 接続確立時間の概要

試行開始から WebRTC の確立までの時間を秒で出します。

```sql
SELECT instance_id,
       COUNT(*) AS connections,
       ROUND(AVG(epoch(webrtc_connected_at - attempt_started_at)), 3) AS avg_seconds
FROM read_parquet('tables/connection_lifecycle/partition_ms=*/partition_start_ms=*/*.parquet')
WHERE webrtc_connected_at IS NOT NULL
GROUP BY instance_id;
```

## 注意事項

- すべてのタイムスタンプは UTC で記録されます (`timestamp` 列は UTC 1970-01-01 からのマイクロ秒)
- `rtc_timestamp` は WebRTC の `performance.timeOrigin + performance.now()` の値 (ミリ秒) です
- `zakuro` テーブルの stop 行はプロセス正常終了時に記録されます。panic / SIGKILL では stop 行が残りません
- `connection` テーブルは Rust 版では 1 接続 1 行を記録します (offer 受信時に 1 度だけ INSERT)
- `connection_lifecycle` は接続 1 本につき 1 行を、接続が終了した時点で記録します。接続の構築に失敗した試行も 1 行として残り、`connection_id` は NULL になります
- `connection_lifecycle` の `end_reason` は `build-failed` / `shutdown` / `duration-expired` / `scenario-disconnect` / `scenario-exit` / `unexpected` のいずれかです
- `connection_lifecycle` の `offer_received_at` は Sora のシグナリングが成立した時刻、`webrtc_connected_at` は PeerConnection が Connected になった時刻です。前者だけがあれば ICE / DTLS で止まったことになります
- `connection_lifecycle` の `*_state` 列は最後に観測した状態です (`peer_connection_state` は `connected` / `failed` など)
- `connection_lifecycle` の `first_*_at` は RTCStats の累積カウンタから観測した時刻です。映像と音声を分けてあるため、「音声だけ流れている」といった失敗を切り分けられます
- `connection_lifecycle` の `samples` はメディアの統計を含むサンプル数です。`samples` が 0 の接続は送受信の有無を判定できていません (接続が短命だった場合に起こります)
- メディアの観測には統計の収集が要るため、`--no-parquet-output` を指定しても接続確立後は `--parquet-interval` ごとに `get_stats` を呼びます (ファイルは生成しません)
- `outcome` は「接続が確立し、有効な種別のメディアが流れていることを観測できたか」を表します。`sendonly` は送信と SFU からのレポート到着、`recvonly` は受信、`sendrecv` はその両方を満たす必要があります
- `outcome` が `unjudged` になるのは、統計サンプルが 1 件も無い場合、映像も音声も無効な場合、確立から猶予 (10 秒) 未満で終了した場合です。成功接続率を出すときは分母から外してください
- `stalled` は「動いていたメディアが 3 サンプル連続で増加しなかった」状態です。成功 / 失敗とは別の軸なので、`outcome = 'success'` かつ `stalled = true` の接続は「メディアは流れたが途中で止まった」ことを表します
- `websocket_connected` は常に `true`、`datachannel_connected` は常に `false` が記録されます (offer 受信時のスナップショット固定値)。動的追跡は未対応です
- `config_mode` は `ARGS` (CLI 引数) または `JSONC` (`--config` 指定) です
- `config_json` の機密フィールド (`client_cert` / `client_key` / `sora_metadata` / `sora_signaling_notify_metadata`) は `"<masked>"` で出力されます
- `rtc_stats_outbound_rtp` の `psnrSum` / `psnrMeasurements` は `record<DOMString, double>` 型のため未対応です
- `--no-parquet-output` 指定時はファイルは生成されず、writer task も起動しません
- `--no-parquet-output` と他の `--parquet-*` 引数を併用した場合、`--no-parquet-output` が優先されます
- 統計サンプルは接続 1 本の 1 tick を 1 メッセージにしてバッチにまとめる。writer が遅れると、同じ接続の未書き込み分は最新の 1 tick だけが残る。チャネル容量 (8192 サンプル) を超えた tick は捨て、`[parquet] dropped stats samples` に件数が出る。`connection`、`connection_lifecycle`、`rtc_stats_codec`、ICE 候補はこの欠落の対象にならない
- 追加 (バッチ組み立て) や確定が連続して 10 回失敗した場合、writer は停止します (`[parquet] too many consecutive write errors`)。失敗したテーブルの行は欠落します
- I/O 失敗で破棄されたセグメントの行は欠落します (`[parquet] segment failed`)。統計の欠落はログで確認します
- `rtc_stats_candidate_pair` の `nominated = true` がその時点の経路。`available_outgoing_bitrate` と `current_round_trip_time` で送信レートを見る
- ake は canary 版 (仕様が変わる可能性がある) のため、zakuro-rs ではバージョンを固定しています
