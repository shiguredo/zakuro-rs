# moqt-rs の rev を b4f015e へ更新する

- Created: 2026-11-30
- Completed: 2026-11-30
- Branch: feature/update-moqt-rs-b4f015e
- Polished: {YYYY-MM-DD}

## 目的

zakuro-moq が依存する `shiguredo_moqt` を moqt-rs の develop 最新に追従させ、moqt-rs 側で
制御ストリームのワイヤ表現が変わった状態でも zakuro-moq が MOQT の peer と相互運用できる
状態を保つ。

## 現状

- `zakuro-moq/Cargo.toml` の `[dependencies.shiguredo_moqt]` の rev は
  `6c9aced3f1d6223c98063a8083efb837c0504289` (2026-11-23) を指している
- moqt-rs develop の最新は `b4f015ef2d166e0ecde96da39fc7965c0efc7ade` (2026-11-30) で、
  `6c9aced` から 26 コミット進んでいる。`6c9aced` は `b4f015e` の祖先であり、
  履歴の作り直しはない
- 差分の主な内容は次のとおり
  - 制御ストリームの SETUP を `0x2F00` 1 回に直した。制御ストリームの先頭 varint は
    SETUP メッセージの Type (`0x2F00`) が stream type を兼ねるため、stream type を前置せず
    SETUP の Type だけを書く (それまでは `0x2F00` がワイヤに 2 回現れていた)
  - QUIC 実装を tobi-quic に一本化し、Multipath QUIC に対応した (s2n-quic と ngtcp2-rs を削除)
  - MSF カタログの CMAF packaging / initRef 対応と、moq-pub / moq-sub の CLI・CI の変更
- 差分に含まれる、zakuro-moq が使う公開 API の変更は次のとおり
  - `MessageDecoder::try_peek_varint` を追加した。バッファを消費せずに先頭 varint を読む
  - `MessageDecoder::try_decode_varint` は data stream の先頭 stream type を消費して読む
    用途に限定することを doc コメントで明記した
  - `stream::encode_control_stream_setup` は stream type を前置しなくなった。SETUP の
    Type から始まるバイト列をそのまま返す
  - `Session::recv_control_stream_type` の契約を doc コメントで明記した。I/O 層は制御
    ストリームの先頭 varint を peek して渡し、`Session::recv_control` が同じ varint を
    SETUP の Type として読む
  - `SessionEvent` と `session::types` に変更はない
- ALPN の識別子は `moqt-23`、対象 draft は draft-ietf-moq-transport-23 で変わっていない
- moqt-rs の `rust-version` は `1.95` のままで、zakuro-rs の MSRV (`1.100`) を超えていない
- rev だけを更新すると、zakuro-moq は制御ストリームの先頭 varint を `try_decode_varint` で
  消費したうえに SETUP をもう 1 通としてデコードしようとする。制御ストリームのワイヤ表現が
  `0x2F00` 1 回に変わったため、peer の SETUP を受理できない

## 設計方針

- `zakuro-moq/Cargo.toml` の rev を `b4f015ef2d166e0ecde96da39fc7965c0efc7ade` に更新し、
  `cargo update -p shiguredo_moqt` で `Cargo.lock` を再生成する
- `accept_control_stream` が呼ぶ `read_stream_type` を、デコーダのバッファを消費しない
  `peek_stream_type` に変える。`MessageDecoder::try_peek_varint` で先頭 varint を読み、
  続く `recv_control_messages` に同じ varint を SETUP の Type として読ませる
- peek した後も同じバイト列が SETUP 1 通としてデコードできることを、`stream::encode_control_stream_setup`
  の出力を `MessageDecoder` に積んで検証する単体テストで担保する
- 制御ストリームへ GOAWAY を書く経路のコメントを、stream type を前置しない新しい表現に
  合わせる (コードの挙動は変えない)
- data stream の先頭 varint は stream 種別そのものであるため、`try_decode_varint` で消費して
  読む既存の経路は変えない
- 既存の PUBLISH / SUBSCRIBE 経路の挙動は変えない

## 完了条件

- `cargo check --locked -p zakuro-moq --all-targets` が通ること
- `cargo fmt --all -- --check` が通ること
- `cargo clippy --locked -p zakuro-moq --all-targets -- -D warnings` が通ること
- `cargo test --locked -p zakuro-moq` が通ること
- `cargo +1.100 check --locked --workspace` が通ること
- `python3 scripts/generate_third_party_licenses.py` を実行したときに、rev の更新に伴う
  正当な差分だけが `THIRD_PARTY_LICENSES.md` に出ること

## 解決方法

- `zakuro-moq/Cargo.toml` の `[dependencies.shiguredo_moqt]` の rev を
  `b4f015ef2d166e0ecde96da39fc7965c0efc7ade` に更新し、`cargo update -p shiguredo_moqt` で
  `Cargo.lock` を再生成した
- `accept_control_stream` が呼ぶ関数を `read_stream_type` (`try_decode_varint` で消費する) から
  `peek_stream_type` (`try_peek_varint` で消費しない) に変え、続く `recv_control_messages` が
  同じ varint を SETUP の Type としてデコードできるようにした
- peek した後も同じバイト列が SETUP 1 通としてデコードできることを
  `control_stream_type_peek_keeps_setup_decodable` で検証するようにした。
  `encode_control_stream_setup` の出力を `MessageDecoder` に積み、
  `peek_control_stream_type` が `SETUP_STREAM_TYPE` を返した後に
  `try_decode_message` が `ControlMessage::Setup` を返すことを確認する
- 制御ストリームへ GOAWAY を書く経路のコメントを、stream type を前置しない新しい表現に
  合わせた。コードの挙動は変えていない
- data stream の先頭 stream type は `try_decode_varint` で消費して読む既存の経路のままにした
- 検証結果
  - `cargo fmt --all -- --check` が通った
  - `cargo clippy --locked -p zakuro-moq --all-targets -- -D warnings` が通った
  - `cargo clippy --locked --workspace --all-targets --features fdk-aac -- -D warnings` が通った
    (prek の pre-commit フック)
  - `cargo test --locked -p zakuro-moq` が通り、127 件が成功した
  - `cargo check --locked -p zakuro-moq --all-targets` が通った
  - `cargo +1.100 check --locked --workspace` が通った
  - `cargo test --locked --workspace --features fdk-aac` が通り、zakuro 316 件 /
    zakuro-core 8 件 / zakuro-moq 127 件が成功した
  - `python3 scripts/generate_third_party_licenses.py` は `THIRD_PARTY_LICENSES.md` に
    差分を出さなかった
  - `/usr/include/fdk-aac/aacdecoder_lib.h` が無い環境のため `make ci` は実行していない。
    fdk-aac の feature を使う検証は `$HOME/.local` に置かれたヘッダーと共有ライブラリを
    `FDK_AAC_INCLUDE_DIR` / `LIBRARY_PATH` / `LD_LIBRARY_PATH` で指定して実行した
