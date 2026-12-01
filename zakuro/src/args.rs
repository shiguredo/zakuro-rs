use nojson::{JsonValueKind, RawJson, RawJsonOwned, RawJsonValue};
use shiguredo_webrtc::{VideoCodecType, log, rtc_log_info, rtc_log_warning};
use sora_sdk::{
    Mp4SampleReader, Role, SoraConnectionContextConfig, VideoAV1Params, VideoCodecCapability,
    VideoH264Params, VideoH265Params, VideoVP9Params,
};

use crate::error::{ErrorMessage, Result};
use crate::ice_server::IceAddressFamily;
use crate::scenario::ScenarioType;

/// プロセス全体で共有する設定 (HTTP サーバー / Ctrl+C ハンドラ / OpenH264 ライブラリ / mTLS / Parquet 等)
#[derive(Debug, Clone)]
pub(crate) struct CommonArgs {
    pub(crate) instance_hatch_rate: f64,
    pub(crate) http_host: Option<String>,
    pub(crate) http_port: Option<u16>,
    pub(crate) openh264: Option<String>,
    pub(crate) insecure: bool,
    pub(crate) client_cert: Option<String>,
    pub(crate) client_key: Option<String>,
    /// Parquet ストアの出力ディレクトリ (デフォルトはカレントディレクトリ)
    pub(crate) parquet_output_dir: String,
    /// Parquet への統計書き込み間隔 (秒)
    pub(crate) parquet_interval: f64,
    /// Parquet 出力を無効化する (`--no-parquet-output`)
    pub(crate) no_parquet_output: bool,
    /// 試験全体の集計結果を書く JSON ファイルのパス (`--summary-json`)
    pub(crate) summary_json: Option<String>,
    /// 成功接続率の下限 (`--threshold-success-rate`、未指定なら判定しない)
    pub(crate) threshold_success_rate: Option<f64>,
    /// 接続確立までの所要時間 p95 の上限 (`--threshold-connect-time-p95-ms`、ミリ秒)
    pub(crate) threshold_connect_time_p95_ms: Option<f64>,
    /// 停止した接続数の上限 (`--threshold-stalled`)
    pub(crate) threshold_stalled: Option<u32>,
    /// 集計から除外する立ち上がり期間 (`--threshold-warmup`、秒)
    pub(crate) threshold_warmup: f64,
    /// libwebrtc のデバッグログ閾値 (`--log-level`, デフォルト: Info)
    pub(crate) log_level: log::Severity,
    /// 抑制するログの部分文字列 (`--log-suppress`、カンマ区切り)
    ///
    /// メッセージ本体または発生元ファイル名に部分一致した行を出力しない。
    pub(crate) log_suppress: Vec<String>,
    /// FDK AAC 共有ライブラリのパス (`--fdk-aac-lib`、feature `fdk-aac` の Linux ビルドで
    /// MP4 の AAC 音声をデコードするときに使用)
    pub(crate) fdk_aac_lib: Option<String>,
}

/// インスタンスごとの設定 (vc 群・Sora 接続 / 映像音声キャプチャ / シナリオ等)
#[derive(Debug, Clone)]
pub(crate) struct InstanceArgs {
    pub(crate) signaling_urls: Vec<String>,
    pub(crate) channel_id: String,
    pub(crate) role: Role,
    pub(crate) client_id: Option<String>,
    pub(crate) bundle_id: Option<String>,
    pub(crate) metadata: Option<String>,
    pub(crate) signaling_notify_metadata: Option<String>,
    pub(crate) vcs: u32,
    pub(crate) vcs_hatch_rate: f64,
    pub(crate) duration: Option<f64>,
    pub(crate) repeat_interval: Option<f64>,
    pub(crate) max_retry: u32,
    pub(crate) retry_interval: f64,
    pub(crate) no_video_device: bool,
    pub(crate) no_audio_device: bool,
    pub(crate) video_input_device: Option<String>,
    pub(crate) resolution: (i32, i32),
    pub(crate) framerate: u32,
    pub(crate) sandstorm: bool,
    pub(crate) input_y4m: Option<String>,
    pub(crate) input_mp4: Option<String>,
    pub(crate) input_wav: Option<String>,
    pub(crate) video_codec_type: Option<String>,
    pub(crate) video_bit_rate: Option<u32>,
    pub(crate) sora_video_vp9_params: Option<VideoVP9Params>,
    pub(crate) sora_video_av1_params: Option<VideoAV1Params>,
    pub(crate) sora_video_h264_params: Option<VideoH264Params>,
    pub(crate) sora_video_h265_params: Option<VideoH265Params>,
    pub(crate) vp8_encoder: Option<String>,
    pub(crate) vp9_encoder: Option<String>,
    pub(crate) av1_encoder: Option<String>,
    pub(crate) h264_encoder: Option<String>,
    pub(crate) h265_encoder: Option<String>,
    pub(crate) audio: bool,
    pub(crate) audio_codec_type: Option<String>,
    pub(crate) audio_bit_rate: Option<u32>,
    pub(crate) data_channels: Option<String>,
    pub(crate) data_channel_signaling: Option<bool>,
    pub(crate) ignore_disconnect_websocket: Option<bool>,
    pub(crate) disconnect_wait_timeout: Option<f64>,
    /// Sora から通知された ICE サーバーの URL に使うアドレスファミリ
    /// (`--sora-ice-address-family`、未指定なら通知された URL をそのまま使う)
    pub(crate) ice_address_family: Option<IceAddressFamily>,
    pub(crate) simulcast: Option<bool>,
    pub(crate) simulcast_request_rid: Option<String>,
    pub(crate) spotlight: Option<bool>,
    pub(crate) spotlight_focus_rid: Option<String>,
    pub(crate) spotlight_unfocus_rid: Option<String>,
    pub(crate) scenario: Option<ScenarioType>,
}

/// JSONC ファイルから抽出した argv 群
///
/// `common_argv` は `CommonArgs` パース用、`instance_argvs[i]` は i 番目の
/// `InstanceArgs` パース用に渡す (どちらも先頭に `program_name` を付与してから
/// `noargs::RawArgs::new` に流す)。`instance_argvs[i]` には JSONC 最上位の
/// テンプレートが先に焼き込まれており、`instances[i]` 由来の引数が末尾に連結されている。
#[derive(Debug)]
pub(crate) struct JsoncConfig {
    pub(crate) common_argv: Vec<String>,
    pub(crate) instance_argvs: Vec<Vec<String>>,
}

/// `CommonArgs` に分類すべきキーかどうか
///
/// `CommonArgs` にフィールドを追加するときは本関数も更新すること。
/// 例外として `show-video-codec-capability` はフィールドを持たない
/// (処理は `parse_args()` の pre-parse で完結し、JSONC では指定エラーになる)。
fn is_common_key(key: &str) -> bool {
    matches!(
        key,
        "instance-hatch-rate"
            | "http-host"
            | "http-port"
            | "openh264"
            | "insecure"
            | "client-cert"
            | "client-key"
            | "parquet-output-dir"
            | "parquet-interval"
            | "no-parquet-output"
            | "summary-json"
            | "threshold-success-rate"
            | "threshold-connect-time-p95-ms"
            | "threshold-stalled"
            | "threshold-warmup"
            | "log-level"
            | "log-suppress"
            | "fdk-aac-lib"
            | "show-video-codec-capability"
    )
}

/// 値を伴わない bool フラグ単体のキー全体 (CommonArgs / InstanceArgs を問わない)
///
/// CLI argv 分割ロジックで「次トークンを値として取るか取らないか」の判別に用いる。
/// 振り分け先 (common / instance) の判定は別途 `is_common_key()` で行うこと。
/// bool フラグを追加するときは本関数も更新すること。
/// `show-video-codec-capability` は pre-parse で必ず消費されるため
/// `split_cli_argv()` には実際には到達しないが、`--help` 表示・JSONC 展開の
/// 整合のため状態遷移を登録しておく (JSONC では指定エラー)。
fn is_flag(key: &str) -> bool {
    matches!(
        key,
        "insecure"  // CommonArgs
            | "no-parquet-output"  // CommonArgs
            | "show-video-codec-capability"  // CommonArgs
            | "no-video-device"  // InstanceArgs
            | "no-audio-device"  // InstanceArgs
            | "sandstorm" // InstanceArgs
    )
}

/// 解像度文字列をパースする
fn parse_resolution(s: &str) -> Result<(i32, i32)> {
    match s {
        "QVGA" => Ok((320, 240)),
        "VGA" => Ok((640, 480)),
        "HD" => Ok((1280, 720)),
        "FHD" => Ok((1920, 1080)),
        "4K" => Ok((3840, 2160)),
        _ => {
            let parts: Vec<&str> = s.split('x').collect();
            if parts.len() != 2 {
                return Err(ErrorMessage::new(format!(
                    "resolution は QVGA/VGA/HD/FHD/4K または WxH で指定してください: {s}"
                ))
                .into());
            }
            let width: i32 = parts[0].parse().map_err(|_| {
                ErrorMessage::new(format!("resolution の幅が不正です: {}", parts[0]))
            })?;
            let height: i32 = parts[1].parse().map_err(|_| {
                ErrorMessage::new(format!("resolution の高さが不正です: {}", parts[1]))
            })?;
            if width <= 0 || height <= 0 {
                return Err(
                    ErrorMessage::new("resolution の幅と高さは正の整数で指定してください").into(),
                );
            }
            Ok((width, height))
        }
    }
}

/// `--sora-video-codec-type` の文字列を VideoCodecType に変換する
pub(crate) fn parse_video_codec_type(s: &str) -> Option<VideoCodecType> {
    match s {
        "vp8" => Some(VideoCodecType::Vp8),
        "vp9" => Some(VideoCodecType::Vp9),
        "av1" => Some(VideoCodecType::Av1),
        "h264" => Some(VideoCodecType::H264),
        "h265" => Some(VideoCodecType::H265),
        _ => None,
    }
}

/// `--vp8-encoder` 等のコーデック実装の文字列を検証する
///
/// 許容値は C++ 版 zakuro (互換目標) の `util.cpp` 内の `video_codec_implementation_map`
/// と揃える。C++ 版は CLI11 の `ignore_case` で大文字小文字を許容するが、
/// zakuro-rs は他の列挙オプションと同様に小文字のみ受理する。
/// 将来 C++ 版に実装が追加された場合は、本関数と main.rs の
/// `resolve_video_codec_implementation` を同期させること。
fn parse_video_codec_implementation(
    option_name: &str,
    value: &str,
) -> std::result::Result<String, String> {
    match value {
        "internal" | "cisco_openh264" | "intel_vpl" | "nvidia_video_codec" | "amd_amf" => {
            Ok(value.to_string())
        }
        _ => Err(format!(
            "--{option_name} は internal/cisco_openh264/intel_vpl/nvidia_video_codec/amd_amf のいずれかで指定してください"
        )),
    }
}

/// `--sora-video-*-params` の JSON 文字列をオブジェクトとして検証し、メンバーごとに処理する
///
/// キー名と値の型は sora_sdk の各 Video*Params の DisplayJson に準拠する。
/// 未知のキーはエラーにする (Sora サーバーは未知キーで params 全体を拒否するため)。
/// 重複キーもエラーにする (Sora サーバーの JSON パーサーでの扱いが不定なため)。
fn for_each_params_member<F>(json: &str, option_name: &str, mut f: F) -> Result<()>
where
    F: FnMut(String, RawJsonValue<'_, '_>) -> Result<()>,
{
    let parsed = RawJsonOwned::parse(json)
        .map_err(|e| ErrorMessage::new(format!("--{option_name} の JSON が不正です: {e}")))?;
    let value = parsed.value();
    // オブジェクト以外は to_object がエラーを返す (メッセージはオブジェクト指定の促しに統一)
    let members = value.to_object().map_err(|e| {
        ErrorMessage::new(format!(
            "--{option_name} は JSON オブジェクトで指定してください: {e}"
        ))
    })?;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (key_value, member) in members {
        let key: String = key_value.try_into().map_err(|_: nojson::JsonParseError| {
            ErrorMessage::new(format!(
                "--{option_name} のキーを文字列として解析できません"
            ))
        })?;
        if !seen.insert(key.clone()) {
            return Err(ErrorMessage::new(format!(
                "--{option_name} のキー '{key}' が重複しています"
            ))
            .into());
        }
        f(key, member)?;
    }
    Ok(())
}

/// コーデックパラメータの JSON メンバーを u32 として読み取り、範囲を検証する
fn params_u32(
    option_name: &str,
    key: &str,
    member: RawJsonValue<'_, '_>,
    min: u32,
    max: u32,
) -> Result<u32> {
    let value: u32 = member.try_into().map_err(|_: nojson::JsonParseError| {
        ErrorMessage::new(format!(
            "--{option_name} の '{key}' は {min} から {max} の範囲の整数で指定してください"
        ))
    })?;
    if !(min..=max).contains(&value) {
        return Err(ErrorMessage::new(format!(
            "--{option_name} の '{key}' は {min} から {max} の範囲で指定してください"
        ))
        .into());
    }
    Ok(value)
}

/// コーデックパラメータの JSON メンバーを bool として読み取る
fn params_bool(option_name: &str, key: &str, member: RawJsonValue<'_, '_>) -> Result<bool> {
    member.try_into().map_err(|_: nojson::JsonParseError| {
        ErrorMessage::new(format!(
            "--{option_name} の '{key}' は true または false で指定してください"
        ))
        .into()
    })
}

/// コーデックパラメータの JSON メンバーを文字列として読み取る
fn params_string(option_name: &str, key: &str, member: RawJsonValue<'_, '_>) -> Result<String> {
    member.try_into().map_err(|_: nojson::JsonParseError| {
        ErrorMessage::new(format!(
            "--{option_name} の '{key}' は文字列で指定してください"
        ))
        .into()
    })
}

/// 未知のキーに対するエラーを生成する
fn unknown_params_key_error(option_name: &str, key: &str) -> Result<()> {
    Err(ErrorMessage::new(format!(
        "--{option_name} に未知のキーが含まれています: '{key}'"
    ))
    .into())
}

/// `--sora-video-vp9-params` の JSON を VideoVP9Params に変換する
///
/// 全キー未指定の空オブジェクトは None に正規化する (空の vp9_params を
/// シグナリングに載せるのを避けるため)。
fn parse_video_vp9_params(json: &str) -> Result<Option<VideoVP9Params>> {
    let mut params = VideoVP9Params::default();
    for_each_params_member(json, "sora-video-vp9-params", |key, member| {
        match key.as_str() {
            // VP9 のプロファイル ID (0-3、Sora サーバーの検証と一致)
            "profile_id" => {
                params.profile_id = Some(params_u32("sora-video-vp9-params", &key, member, 0, 3)?);
                Ok(())
            }
            _ => unknown_params_key_error("sora-video-vp9-params", &key),
        }
    })?;
    if params == VideoVP9Params::default() {
        Ok(None)
    } else {
        Ok(Some(params))
    }
}

/// `--sora-video-av1-params` の JSON を VideoAV1Params に変換する
///
/// 全キー未指定の空オブジェクトは None に正規化する (空の av1_params を
/// シグナリングに載せるのを避けるため)。
fn parse_video_av1_params(json: &str) -> Result<Option<VideoAV1Params>> {
    let mut params = VideoAV1Params::default();
    for_each_params_member(json, "sora-video-av1-params", |key, member| {
        match key.as_str() {
            // AV1 のプロファイル (0-2、Sora サーバーの検証と一致)
            "profile" => {
                params.profile = Some(params_u32("sora-video-av1-params", &key, member, 0, 2)?);
                Ok(())
            }
            // AV1 のレベルインデックス (0-31、Sora サーバーの検証と一致)
            "level_idx" => {
                params.level_idx = Some(params_u32("sora-video-av1-params", &key, member, 0, 31)?);
                Ok(())
            }
            // AV1 のティア (0-1、Sora サーバーの検証と一致)
            "tier" => {
                params.tier = Some(params_u32("sora-video-av1-params", &key, member, 0, 1)?);
                Ok(())
            }
            _ => unknown_params_key_error("sora-video-av1-params", &key),
        }
    })?;
    if params == VideoAV1Params::default() {
        Ok(None)
    } else {
        Ok(Some(params))
    }
}

/// `--sora-video-h264-params` の JSON を VideoH264Params に変換する
///
/// 全キー未指定の空オブジェクトは None に正規化する (空の h264_params を
/// シグナリングに載せるのを避けるため)。
fn parse_video_h264_params(json: &str) -> Result<Option<VideoH264Params>> {
    let mut params = VideoH264Params::default();
    for_each_params_member(json, "sora-video-h264-params", |key, member| {
        match key.as_str() {
            // H.264 のプロファイルレベル ID (例: "42e01f")
            "profile_level_id" => {
                params.profile_level_id =
                    Some(params_string("sora-video-h264-params", &key, member)?);
                Ok(())
            }
            // B フレームの有効/無効。Sora サーバー側の sora.conf の h264_b_frame 設定が必要
            "b_frame" => {
                params.b_frame = Some(params_bool("sora-video-h264-params", &key, member)?);
                Ok(())
            }
            _ => unknown_params_key_error("sora-video-h264-params", &key),
        }
    })?;
    if params == VideoH264Params::default() {
        Ok(None)
    } else {
        Ok(Some(params))
    }
}

/// `--sora-video-h265-params` の JSON を VideoH265Params に変換する
///
/// 全キー未指定の空オブジェクトは None に正規化する (空の h265_params を
/// シグナリングに載せるのを避けるため)。
fn parse_video_h265_params(json: &str) -> Result<Option<VideoH265Params>> {
    let mut params = VideoH265Params::default();
    for_each_params_member(json, "sora-video-h265-params", |key, member| {
        match key.as_str() {
            "profile_id" => {
                params.profile_id = Some(params_u32("sora-video-h265-params", &key, member, 0, 31)?);
                Ok(())
            }
            "tier_flag" => {
                params.tier_flag = Some(params_u32("sora-video-h265-params", &key, member, 0, 1)?);
                Ok(())
            }
            // 送信モード (SRST / MRST / MRMT)
            "tx_mode" => {
                let v = params_string("sora-video-h265-params", &key, member)?;
                if !matches!(v.as_str(), "SRST" | "MRST" | "MRMT") {
                    return Err(ErrorMessage::new(format!(
                        "--sora-video-h265-params の '{key}' は SRST/MRST/MRMT のいずれかで指定してください"
                    ))
                    .into());
                }
                params.tx_mode = Some(v);
                Ok(())
            }
            // B フレームの有効/無効。Sora サーバー側の sora.conf の h265_b_frame 設定が必要
            "b_frame" => {
                params.b_frame = Some(params_bool("sora-video-h265-params", &key, member)?);
                Ok(())
            }
            // level_id は sora_sdk が文字列型で保持するため (DisplayJson では "120")、
            // Sora サーバーの整数検証 (0-255) と一致せず h265_params 全体が拒否される
            "level_id" => {
                Err(ErrorMessage::new(
                    "--sora-video-h265-params の 'level_id' はサポートされていません (sora_sdk の文字列型での保持が Sora サーバーの整数検証と一致しないため)。'profile_id' / 'tier_flag' / 'tx_mode' / 'b_frame' を指定してください",
                )
                .into())
            }
            _ => unknown_params_key_error("sora-video-h265-params", &key),
        }
    })?;
    if params == VideoH265Params::default() {
        Ok(None)
    } else {
        Ok(Some(params))
    }
}

/// コーデックパラメータ指定とコーデック種別の整合を検証する
///
/// params は対応するコーデック種別の指定を前提とする。build_video が
/// codec type 未指定時に VP8 へフォールバックするため、ここで検証しないと
/// params が黙って無視される。
fn validate_video_params_codec_type(
    video_codec_type: Option<&str>,
    vp9_params: &Option<VideoVP9Params>,
    av1_params: &Option<VideoAV1Params>,
    h264_params: &Option<VideoH264Params>,
    h265_params: &Option<VideoH265Params>,
) -> Result<()> {
    for (option_name, specified, expected) in [
        ("sora-video-vp9-params", vp9_params.is_some(), "vp9"),
        ("sora-video-av1-params", av1_params.is_some(), "av1"),
        ("sora-video-h264-params", h264_params.is_some(), "h264"),
        ("sora-video-h265-params", h265_params.is_some(), "h265"),
    ] {
        if specified && video_codec_type != Some(expected) {
            let hint = match video_codec_type {
                Some(t) => format!("。指定された codec type は '{t}' です"),
                None => "。codec type が指定されていません".to_string(),
            };
            return Err(ErrorMessage::new(format!(
                "--{option_name} を指定するには --sora-video-codec-type {expected} の指定が必要です{hint}"
            ))
            .into());
        }
    }
    Ok(())
}

/// 単一の JSON 値を `--{key} {value}` の形に展開する
///
/// JSONC 最上位 / `instances[i]` 内のどちらでも同じ規則を使うため切り出し。
/// `instances[i]` 内では `sora` ネストは `--sora-{subkey}` にフラット展開する
/// (本関数は呼び出し側で `sora` を処理した後の単一値に対して呼ぶ)。
fn push_kv(key: &str, value: RawJsonValue<'_, '_>, argv: &mut Vec<String>) -> Result<()> {
    match value.kind() {
        JsonValueKind::Boolean => {
            let b: bool = value
                .try_into()
                .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?;
            if b {
                argv.push(format!("--{key}"));
            } else {
                rtc_log_warning!(
                    "boolean false for '{}' cannot override template true; last-wins deduplication keeps the first occurrence on CLI override",
                    key,
                );
            }
        }
        JsonValueKind::String => {
            let s: String = value
                .try_into()
                .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?;
            if s.contains("${") {
                return Err(ErrorMessage::new(format!(
                    "環境変数置換 '${{...}}' は未対応です (key: '{key}')"
                ))
                .into());
            }
            argv.push(format!("--{key}"));
            argv.push(s);
        }
        JsonValueKind::Integer | JsonValueKind::Float => {
            argv.push(format!("--{key}"));
            argv.push(value.as_raw_str().to_string());
        }
        _ => {
            // Array / Object はそのまま JSON 文字列として渡す
            argv.push(format!("--{key}"));
            argv.push(value.as_raw_str().to_string());
        }
    }
    Ok(())
}

/// 文字列または文字列配列をカンマ結合した 1 つの文字列にする
///
/// `--log-suppress` / `--sora-signaling-url` のように `split(',')` で受ける
/// オプション用。`label` はエラーメッセージに使う設定キー名。空の配列は要素が 1 つも
/// 無い指定ミスなのでエラーにする (空の文字列は `split(',')` の結果が空要素 1 つになり、
/// 本パース側で弾かれる)。
fn comma_join_string_value(value: RawJsonValue<'_, '_>, label: &str) -> Result<String> {
    match value.kind() {
        JsonValueKind::String => {
            let s: String = value
                .try_into()
                .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?;
            if s.contains("${") {
                return Err(ErrorMessage::new(format!(
                    "環境変数置換 '${{...}}' は未対応です (key: '{label}')"
                ))
                .into());
            }
            Ok(s)
        }
        JsonValueKind::Array => {
            let mut joined = String::new();
            let mut first = true;
            for element in value
                .to_array()
                .map_err(|e| ErrorMessage::new(format!("{label} parse error: {e}")))?
            {
                let s: String = match element.kind() {
                    JsonValueKind::String => element
                        .try_into()
                        .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?,
                    _ => {
                        return Err(ErrorMessage::new(format!(
                            "{label} の要素は文字列で指定してください"
                        ))
                        .into());
                    }
                };
                if s.contains("${") {
                    return Err(ErrorMessage::new(format!(
                        "環境変数置換 '${{...}}' は未対応です ({label}: '{s}')"
                    ))
                    .into());
                }
                if !first {
                    joined.push(',');
                }
                joined.push_str(&s);
                first = false;
            }
            if joined.is_empty() {
                return Err(
                    ErrorMessage::new(format!("{label} に空の配列は指定できません")).into(),
                );
            }
            Ok(joined)
        }
        _ => Err(ErrorMessage::new(format!(
            "{label} は文字列または文字列の配列で指定してください"
        ))
        .into()),
    }
}

/// `sora` キー配下のオブジェクトを `--sora-{subkey}` 群に展開する
///
/// `sora.signaling-url` が配列の場合のみカンマ結合して 1 引数に詰める
/// (zakuro-rs の `--sora-signaling-url` は `split(',')` 仕様のため)。
/// それ以外の Array / Object は `push_kv()` の規則で 1 引数化する。
fn flatten_sora_object(
    sora_value: RawJsonValue<'_, '_>,
    argv: &mut Vec<String>,
    label: &str,
) -> Result<()> {
    if sora_value.kind() != JsonValueKind::Object {
        return Err(ErrorMessage::new(format!("'sora' must be a JSON object (in {label})")).into());
    }
    let members = sora_value
        .to_object()
        .map_err(|e| ErrorMessage::new(format!("sora object parse error: {e}")))?;
    for (key_value, value) in members {
        let key: String = key_value
            .try_into()
            .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?;

        if key == "signaling-url" && value.kind() == JsonValueKind::Array {
            // 配列をカンマ結合して 1 引数で渡す
            let joined = comma_join_string_value(value, "sora.signaling-url")?;
            argv.push("--sora-signaling-url".to_string());
            argv.push(joined);
        } else {
            push_kv(&format!("sora-{key}"), value, argv)?;
        }
    }
    Ok(())
}

/// 1.2 節「初期実装の対象外」キーを判定する
///
/// 該当キーは警告ログを出して無視する (最上位・`instances[i]` 内の両方で同じ規則)。
fn is_unsupported_key(key: &str) -> bool {
    matches!(key, "instance-num" | "name")
}

/// JSONC 設定ファイルを読み込み、`JsoncConfig` を構築する
pub(crate) fn load_jsonc_config(path: &str) -> Result<JsoncConfig> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| ErrorMessage::new(format!("config file read error: {e}")))?;
    parse_jsonc_config(&content)
}

/// JSONC 文字列を通常起動と同じ規則でパース・検証する (`zakuro lint` 用)
///
/// CLI 上書きは空。Sora 接続・ファイル実体の読み込み (OpenH264 dlopen / PEM) は行わない。
/// 構文エラーは呼び出し側で位置付き診断するため、ここでは意味検証に失敗した場合の
/// `AppError` をそのまま返す。
pub(crate) fn validate_jsonc_config_str(content: &str) -> Result<(CommonArgs, Vec<InstanceArgs>)> {
    let JsoncConfig {
        common_argv,
        instance_argvs,
    } = parse_jsonc_config(content)?;
    parse_args_from_argv(
        env!("CARGO_PKG_NAME"),
        common_argv,
        Vec::new(),
        instance_argvs,
        Vec::new(),
    )
}

/// JSONC 文字列をパースして `JsoncConfig` を構築する
///
/// テストから直接呼び出せるように env / I/O 依存を持たない。
fn parse_jsonc_config(content: &str) -> Result<JsoncConfig> {
    let (json, _) = RawJson::parse_jsonc(content)
        .map_err(|e| ErrorMessage::new(format!("config file parse error: {e}")))?;
    let root = json.value();
    if root.kind() != JsonValueKind::Object {
        return Err(ErrorMessage::new("config file must be a JSON object").into());
    }

    let mut common_argv: Vec<String> = Vec::new();
    let mut instance_template_argv: Vec<String> = Vec::new();
    let mut instances_value: Option<RawJsonValue<'_, '_>> = None;

    let members = root
        .to_object()
        .map_err(|e| ErrorMessage::new(format!("config file parse error: {e}")))?;
    for (key_value, value) in members {
        let key: String = key_value
            .try_into()
            .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?;

        // 再帰ロード防止
        if key == "config" {
            return Err(
                ErrorMessage::new("'config' cannot be specified inside config file").into(),
            );
        }
        // --show-video-codec-capability は CLI の pre-parse で処理する専用フラグのため、
        // config ファイルでは意味を持たない (静かに無視せず明示エラーにする)
        if key == "show-video-codec-capability" {
            return Err(ErrorMessage::new(
                "'show-video-codec-capability' can only be specified via CLI",
            )
            .into());
        }

        // ${...} 形式の環境変数置換は現バージョンでは未対応 (エラーで起動を拒否する)
        if value.kind() == JsonValueKind::String && value.as_raw_str().contains("${") {
            return Err(ErrorMessage::new(format!(
                "環境変数置換 '${{...}}' は未対応です (key: '{key}')"
            ))
            .into());
        }

        if key == "instances" {
            instances_value = Some(value);
        } else if key == "log-suppress" {
            // 配列はカンマ結合して 1 引数にする (`--log-suppress` は `split(',')` 仕様)
            let joined = comma_join_string_value(value, "log-suppress")?;
            common_argv.push("--log-suppress".to_string());
            common_argv.push(joined);
        } else if is_common_key(&key) {
            push_kv(&key, value, &mut common_argv)?;
        } else if is_unsupported_key(&key) {
            rtc_log_warning!("Unsupported top-level config key '{}', ignoring", key);
        } else if key == "sora" {
            flatten_sora_object(value, &mut instance_template_argv, "top level")?;
        } else {
            push_kv(&key, value, &mut instance_template_argv)?;
        }
    }

    // `instances` キーが無ければテンプレートのみで 1 インスタンス分扱う (後方互換)
    let instance_argvs = match instances_value {
        Some(value) => expand_instances(value, &instance_template_argv)?,
        None => vec![instance_template_argv],
    };

    Ok(JsoncConfig {
        common_argv,
        instance_argvs,
    })
}

/// `instances` 配列を展開する
fn expand_instances(value: RawJsonValue<'_, '_>, template: &[String]) -> Result<Vec<Vec<String>>> {
    if value.kind() != JsonValueKind::Array {
        return Err(ErrorMessage::new("'instances' must be a JSON array").into());
    }

    let elements: Vec<RawJsonValue<'_, '_>> = value
        .to_array()
        .map_err(|e| ErrorMessage::new(format!("instances parse error: {e}")))?
        .collect();
    if elements.is_empty() {
        return Err(ErrorMessage::new("instances は 1 から 64 の範囲で指定してください").into());
    }
    if elements.len() > 64 {
        return Err(ErrorMessage::new("instances は 1 から 64 の範囲で指定してください").into());
    }

    let mut result: Vec<Vec<String>> = Vec::new();
    for (i, instance) in elements.into_iter().enumerate() {
        if instance.kind() != JsonValueKind::Object {
            return Err(ErrorMessage::new(format!(
                "instances[{i}] は JSON オブジェクトで指定してください"
            ))
            .into());
        }

        let mut argv: Vec<String> = template.to_vec();
        let members = instance
            .to_object()
            .map_err(|e| ErrorMessage::new(format!("instances[{i}] parse error: {e}")))?;
        for (key_value, value) in members {
            let key: String = key_value
                .try_into()
                .map_err(|e: nojson::JsonParseError| ErrorMessage::new(format!("{e}")))?;

            if key == "config" {
                return Err(ErrorMessage::new(format!(
                    "'config' cannot be specified inside instances[{i}]"
                ))
                .into());
            }
            if is_common_key(&key) {
                return Err(ErrorMessage::new(format!(
                    "common option '{key}' cannot be specified inside instances[{i}]"
                ))
                .into());
            }
            // `instances[i]` 内に `sora-*` のフラットキーを書かれると `sora` Object 形式と
            // 衝突するためサイレント上書きにせずエラーにする
            if key != "sora" && key.starts_with("sora-") {
                return Err(ErrorMessage::new(format!(
                    "'{key}' must be nested under 'sora' object inside instances[{i}]"
                ))
                .into());
            }
            // ${...} 形式の環境変数置換は現バージョンでは未対応 (エラーで起動を拒否する)
            if value.kind() == JsonValueKind::String && value.as_raw_str().contains("${") {
                return Err(ErrorMessage::new(format!(
                    "環境変数置換 '${{...}}' は未対応です (instances[{i}] key: '{key}')"
                ))
                .into());
            }
            if is_unsupported_key(&key) {
                rtc_log_warning!(
                    "Unsupported config key '{}' in instances[{}], ignoring",
                    key,
                    i,
                );
                continue;
            }
            if key == "sora" {
                flatten_sora_object(value, &mut argv, &format!("instances[{i}]"))?;
            } else {
                push_kv(&key, value, &mut argv)?;
            }
        }
        result.push(argv);
    }

    Ok(result)
}

/// `std::env::args()` を `[CommonArgs 用, InstanceArgs 用]` に分割する
///
/// 分割は `is_common_key()` で振り分け、「次トークンを値として取るか取らないか」は
/// `is_flag()` で判定する (振り分け先と独立)。
///
/// `--config` / `--help` / `--version` は呼び出し元で除外済みである前提。
fn split_cli_argv(cli_argv: Vec<String>) -> Result<(Vec<String>, Vec<String>)> {
    let mut common: Vec<String> = Vec::new();
    let mut instance: Vec<String> = Vec::new();
    let mut i = 0;
    while i < cli_argv.len() {
        let token = &cli_argv[i];
        if let Some(eq_pos) = token.find('=')
            && token.starts_with("--")
        {
            // --key=value 形式
            let key = &token[2..eq_pos];
            if is_common_key(key) {
                common.push(token.clone());
            } else {
                instance.push(token.clone());
            }
            i += 1;
            continue;
        }
        if let Some(key) = token.strip_prefix("--") {
            if is_flag(key) {
                if is_common_key(key) {
                    common.push(token.clone());
                } else {
                    instance.push(token.clone());
                }
                i += 1;
                continue;
            }
            // 値付きオプション: 次トークンが -- 始まりの場合はエラー
            if i + 1 < cli_argv.len() && cli_argv[i + 1].starts_with("--") {
                return Err(ErrorMessage::new(format!(
                    "オプション {token} の値が -- で始まる別オプション ({}) になっています。key=value 形式で指定してください",
                    cli_argv[i + 1]
                ))
                .into());
            }
            if is_common_key(key) {
                common.push(token.clone());
                if i + 1 < cli_argv.len() {
                    common.push(cli_argv[i + 1].clone());
                }
            } else {
                instance.push(token.clone());
                if i + 1 < cli_argv.len() {
                    instance.push(cli_argv[i + 1].clone());
                }
            }
            i += 2;
            continue;
        }
        // 想定外の素のトークン (positional) はそのまま InstanceArgs 側に流す
        instance.push(token.clone());
        i += 1;
    }
    Ok((common, instance))
}

/// 同名オプション・フラグが複数登場する argv を「後勝ち重複除去」する
///
/// noargs::OptSpec::take() は **先勝ち** で最初の 1 つを消費し、残りは未消費のまま
/// `finish()` で「unexpected argument」エラーになる。テンプレート (JSONC 最上位)、
/// `instances[i]`、CLI の優先順位を後勝ちで実現するため、argv 連結後に本関数で
/// 前処理する。
///
/// 値付きオプション (`--key value`) は 2 トークンを 1 ユニット、bool フラグ
/// (`--insecure` 等) と `--key=value` は 1 トークンを 1 ユニットとして扱う。
/// 後ろから走査して、同じキーのユニットが既に採用されていれば後続をスキップする。
fn dedupe_argv_last_wins(argv: Vec<String>) -> Vec<String> {
    // 1 ユニット = キー + 値 (値付きオプション) または キー単体 (フラグ・`--key=value`)
    let mut units: Vec<Vec<String>> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let token = &argv[i];
        if token.starts_with("--") && token.contains('=') {
            units.push(vec![token.clone()]);
            i += 1;
        } else if let Some(key) = token.strip_prefix("--") {
            if is_flag(key) || i + 1 >= argv.len() {
                units.push(vec![token.clone()]);
                i += 1;
            } else {
                units.push(vec![token.clone(), argv[i + 1].clone()]);
                i += 2;
            }
        } else {
            // 想定外の素のトークンはそのまま 1 ユニット (positional)
            units.push(vec![token.clone()]);
            i += 1;
        }
    }

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut result_rev: Vec<Vec<String>> = Vec::new();
    for unit in units.into_iter().rev() {
        let first = &unit[0];
        let key = if let Some(eq_pos) = first.find('=') {
            first[..eq_pos].to_string()
        } else {
            first.clone()
        };
        // positional は dedupe しない (key が "--" で始まらない場合)
        if key.starts_with("--") {
            if seen.insert(key) {
                result_rev.push(unit);
            }
        } else {
            result_rev.push(unit);
        }
    }
    result_rev.reverse();
    result_rev.into_iter().flatten().collect()
}

/// `CommonArgs` 用の noargs::RawArgs を構築してパースする
fn parse_common_args(program_name: &str, argv: Vec<String>) -> Result<(CommonArgs, String)> {
    // help_mode (= --help / -h 指定時) ではファイル存在チェックなどの副作用検査を skip する
    // (example 値の `libopenh264-2.6.0-mac-arm64.dylib` などはユーザー環境に存在しないため)
    let help_mode = argv.iter().any(|s| s == "--help" || s == "-h");
    let mut merged: Vec<String> = vec![program_name.to_string()];
    merged.extend(dedupe_argv_last_wins(argv));
    let mut args = noargs::RawArgs::new(merged.into_iter());
    args.metadata_mut().app_name = env!("CARGO_PKG_NAME");
    args.metadata_mut().app_description = "Sora WebRTC SFU 負荷試験ツール (CommonArgs)";

    // --help / -h 検出時に finish() がヘルプテキストを返すよう help_mode を立てる
    noargs::HELP_FLAG.take_help(&mut args);

    let instance_hatch_rate: f64 = noargs::opt("instance-hatch-rate")
        .doc("Instance start rate (instances per second, default: 1.0). Multiple instances can only be specified via the JSONC `instances` array")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<f64>())?
        .unwrap_or(1.0);

    let http_host: Option<String> = noargs::opt("http-host")
        .doc("HTTP server host address")
        .example("0.0.0.0")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let http_port: Option<u16> = noargs::opt("http-port")
        .doc("HTTP server port number")
        .example("8080")
        .take(&mut args)
        .present_and_then(|o| {
            o.value()
                .parse::<u16>()
                .map_err(|_| "http-port は 0-65535 の整数で指定してください")
        })?;

    let openh264: Option<String> = noargs::opt("openh264")
        .doc("OpenH264 shared library path")
        .example("libopenh264-2.6.0-mac-arm64.dylib")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("openh264: library file not found");
            }
            Ok(path)
        })?;

    let insecure = noargs::flag("insecure")
        .doc("Skip TLS certificate verification")
        .take(&mut args)
        .is_present();

    let client_cert: Option<String> = noargs::opt("client-cert")
        .doc("mTLS client certificate file path (PEM)")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("client-cert: file not found");
            }
            Ok(path)
        })?;

    let client_key: Option<String> = noargs::opt("client-key")
        .doc("mTLS client private key file path (PEM)")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("client-key: file not found");
            }
            Ok(path)
        })?;

    // --no-parquet-output は単独フラグ
    let no_parquet_output = noargs::flag("no-parquet-output")
        .doc("Disable Parquet stats output")
        .take(&mut args)
        .is_present();

    // --parquet-output-dir は値付きオプション
    // `--no-parquet-output` 指定時はディレクトリ存在検証をスキップする (優先されるため)
    // 明示指定されたかは `dir_presented` フラグで記録し、あとで --no-parquet-output 併用を警告する
    let mut dir_presented = false;
    let parquet_output_dir: String = noargs::opt("parquet-output-dir")
        .doc("Parquet store output directory (default: current directory)")
        .example(".")
        .take(&mut args)
        .present_and_then(|o| {
            dir_presented = true;
            let dir = o.value().to_string();
            if !help_mode && !no_parquet_output && !std::path::Path::new(&dir).is_dir() {
                return Err("parquet-output-dir: directory not found");
            }
            Ok(dir)
        })?
        .unwrap_or_else(|| ".".to_string());

    // --summary-json は値付きオプション
    // 出力先のディレクトリが無い場合は起動時にエラーにする (実行し終えてから気づくのを避ける)
    let summary_json: Option<String> = noargs::opt("summary-json")
        .doc("Write the run summary as JSON to this file")
        .example("summary.json")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode
                && let Some(parent) = std::path::Path::new(&path).parent()
                && !parent.as_os_str().is_empty()
                && !parent.is_dir()
            {
                return Err("summary-json: directory not found");
            }
            Ok(path)
        })?;

    // --threshold-success-rate は 0.0 以上 1.0 以下の inclusive 範囲
    let threshold_success_rate: Option<f64> = noargs::opt("threshold-success-rate")
        .doc("Minimum success rate of connections (0.0 to 1.0)")
        .example("0.99")
        .take(&mut args)
        .present_and_then(|o| {
            let v: f64 = o
                .value()
                .parse()
                .map_err(|_| "threshold-success-rate は 0.0 から 1.0 の範囲で指定してください")?;
            if !(0.0..=1.0).contains(&v) {
                return Err("threshold-success-rate は 0.0 から 1.0 の範囲で指定してください");
            }
            Ok(v)
        })?;

    // --threshold-connect-time-p95-ms は正の数
    let threshold_connect_time_p95_ms: Option<f64> = noargs::opt("threshold-connect-time-p95-ms")
        .doc("Maximum p95 of connection establishment time (milliseconds)")
        .example("3000")
        .take(&mut args)
        .present_and_then(|o| {
            let v: f64 = o
                .value()
                .parse()
                .map_err(|_| "threshold-connect-time-p95-ms は正の数で指定してください")?;
            if v <= 0.0 {
                return Err("threshold-connect-time-p95-ms は正の数で指定してください");
            }
            Ok(v)
        })?;

    // --threshold-stalled は 0 以上の整数
    let threshold_stalled: Option<u32> = noargs::opt("threshold-stalled")
        .doc("Maximum number of connections whose media stalled")
        .example("2")
        .take(&mut args)
        .present_and_then(|o| {
            let Ok(v) = o.value().parse::<u32>() else {
                return Err("threshold-stalled は 0 以上の整数で指定してください");
            };
            Ok(v)
        })?;

    // --threshold-warmup は 0 以上 86400 以下の inclusive 範囲 (デフォルト: 0 で除外しない)
    let threshold_warmup: f64 = noargs::opt("threshold-warmup")
        .doc("Exclude connections that ended within this period from the summary (seconds, default: 0)")
        .example("10")
        .take(&mut args)
        .present_and_then(|o| {
            let Ok(v) = o.value().parse::<f64>() else {
                return Err("threshold-warmup は 0 から 86400 の範囲で指定してください");
            };
            if !(0.0..=86400.0).contains(&v) {
                return Err("threshold-warmup は 0 から 86400 の範囲で指定してください");
            }
            Ok(v)
        })?
        .unwrap_or(0.0);

    // --parquet-interval は 0.1 以上 86400 以下の inclusive 範囲
    let mut interval_presented = false;
    let parquet_interval: f64 = noargs::opt("parquet-interval")
        .doc("Parquet stats write interval (seconds, default: 1.0)")
        .take(&mut args)
        .present_and_then(|o| {
            interval_presented = true;
            let v: f64 = o
                .value()
                .parse()
                .map_err(|_| "parquet-interval は 0.1 から 86400 の範囲で指定してください")?;
            if !(0.1..=86400.0).contains(&v) {
                return Err("parquet-interval は 0.1 から 86400 の範囲で指定してください");
            }
            Ok(v)
        })?
        .unwrap_or(1.0);

    // --log-level は小文字の列挙値のみ受理する (大文字・数値は拒否)
    let log_level: log::Severity = noargs::opt("log-level")
        .doc("Log level (verbose/info/warning/error/none, default: info)")
        .take(&mut args)
        .present_and_then(|o| parse_log_level_str(o.value()))?
        .unwrap_or(log::Severity::Info);

    // --log-suppress は抑制するログの部分文字列 (カンマ区切り)。
    // メッセージ本体または発生元ファイル名に部分一致した行を出力しない
    let log_suppress: Vec<String> = noargs::opt("log-suppress")
        .doc("Log substrings to suppress (comma separated, matched against the message or the source file name)")
        .example("Failed to lookup send time for packet")
        .take(&mut args)
        .present_and_then(|o| parse_log_suppress_str(o.value()))?
        .unwrap_or_default();

    // --fdk-aac-lib は値付きオプション (--openh264 と同様にファイル存在を検証する)
    let fdk_aac_lib: Option<String> = noargs::opt("fdk-aac-lib")
        .doc("FDK AAC shared library path (required to decode AAC audio in MP4, Linux only)")
        .example("libfdk-aac.so.2")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("fdk-aac-lib: library file not found");
            }
            Ok(path)
        })?;

    // --show-video-codec-capability はヘルプに表示するための定義のみで、
    // 実際の処理は parse_args() の pre-parse 段階で行う (単独起動時に
    // InstanceArgs の必須引数を要求しないため)。JSONC からの指定はエラーになる。
    noargs::flag("show-video-codec-capability")
        .doc("Show video codec capability and exit")
        .take(&mut args);

    // --no-parquet-output と他の --parquet-* 引数の併用検知
    // (引数の登場順を問わず --no-parquet-output が指定されていれば警告 1 回)
    if no_parquet_output && (dir_presented || interval_presented) {
        rtc_log_warning!("--no-parquet-output specified, ignoring other --parquet-* options");
    }

    let help = args.finish()?.unwrap_or_default();

    // help_mode のときは早期 return: バリデーションは skip し、戻り値の CommonArgs はダミー値とする
    // (呼び出し側はヘルプテキストのみを参照する想定)
    if !help.is_empty() {
        return Ok((
            CommonArgs {
                instance_hatch_rate,
                http_host,
                http_port,
                openh264,
                insecure,
                client_cert,
                client_key,
                parquet_output_dir,
                parquet_interval,
                no_parquet_output,
                summary_json,
                threshold_success_rate,
                threshold_connect_time_p95_ms,
                threshold_stalled,
                threshold_warmup,
                log_level,
                log_suppress,
                fdk_aac_lib,
            },
            help,
        ));
    }

    if instance_hatch_rate <= 0.0 {
        return Err(ErrorMessage::new("instance-hatch-rate は正の数で指定してください").into());
    }
    if http_host.is_some() != http_port.is_some() {
        return Err(
            ErrorMessage::new("--http-host と --http-port は両方指定する必要があります").into(),
        );
    }
    if client_cert.is_some() != client_key.is_some() {
        return Err(ErrorMessage::new(
            "--client-cert と --client-key は両方指定する必要があります",
        )
        .into());
    }

    Ok((
        CommonArgs {
            instance_hatch_rate,
            http_host,
            http_port,
            openh264,
            insecure,
            client_cert,
            client_key,
            parquet_output_dir,
            parquet_interval,
            no_parquet_output,
            summary_json,
            threshold_success_rate,
            threshold_connect_time_p95_ms,
            threshold_stalled,
            threshold_warmup,
            log_level,
            log_suppress,
            fdk_aac_lib,
        },
        help,
    ))
}

/// `InstanceArgs` 用の noargs::RawArgs を構築してパースする
fn parse_instance_args(program_name: &str, argv: Vec<String>) -> Result<(InstanceArgs, String)> {
    // help_mode (= --help / -h 指定時) ではファイル存在チェックなどの副作用検査を skip する
    let help_mode = argv.iter().any(|s| s == "--help" || s == "-h");
    let mut merged: Vec<String> = vec![program_name.to_string()];
    merged.extend(dedupe_argv_last_wins(argv));
    let mut args = noargs::RawArgs::new(merged.into_iter());
    args.metadata_mut().app_name = env!("CARGO_PKG_NAME");
    args.metadata_mut().app_description = "Sora WebRTC SFU 負荷試験ツール (InstanceArgs)";

    // --help / -h 検出時に finish() がヘルプテキストを返すよう help_mode を立てる
    noargs::HELP_FLAG.take_help(&mut args);

    let signaling_urls: Vec<String> = noargs::opt("sora-signaling-url")
        .doc("Sora WebSocket signaling URL (comma-separated, multiple URLs allowed)")
        .example("wss://sora.example.com/signaling")
        .take(&mut args)
        .then(|o| Ok::<_, &str>(o.value().split(',').map(|s| s.trim().to_string()).collect()))?;

    let channel_id: String = noargs::opt("sora-channel-id")
        .doc("Sora channel ID")
        .example("zakuro-test")
        .take(&mut args)
        .then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let role_arg: String = noargs::opt("sora-role")
        .doc("Sora role (sendonly, recvonly, sendrecv)")
        .example("sendonly")
        .take(&mut args)
        .then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let client_id: Option<String> = noargs::opt("sora-client-id")
        .doc("Sora client ID")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let bundle_id: Option<String> = noargs::opt("sora-bundle-id")
        .doc("Sora bundle ID")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let metadata: Option<String> = noargs::opt("sora-metadata")
        .doc("Sora connect message metadata (JSON)")
        .example(r#"{"key":"value"}"#)
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let signaling_notify_metadata: Option<String> = noargs::opt("sora-signaling-notify-metadata")
        .doc("Sora signaling notify metadata (JSON)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let vcs: u32 = noargs::opt("vcs")
        .doc("Virtual client count (1-1000, default: 1)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<u32>())?
        .unwrap_or(1);

    let vcs_hatch_rate: f64 = noargs::opt("vcs-hatch-rate")
        .doc("Virtual client start rate (clients per second, default: 1.0)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<f64>())?
        .unwrap_or(1.0);

    let duration: Option<f64> = noargs::opt("duration")
        .doc("Virtual client connection duration (seconds, unlimited if omitted)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<f64>())?;

    let repeat_interval: Option<f64> = noargs::opt("repeat-interval")
        .doc("Reconnection interval after duration (seconds)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<f64>())?;

    let max_retry: u32 = noargs::opt("max-retry")
        .doc("Maximum retry count on connection failure (default: 0)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<u32>())?
        .unwrap_or(0);

    let retry_interval: f64 = noargs::opt("retry-interval")
        .doc("Retry interval (seconds, default: 60.0)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<f64>())?
        .unwrap_or(60.0);

    let no_video_device = noargs::flag("no-video-device")
        .doc("Disable video device")
        .take(&mut args)
        .is_present();

    let no_audio_device = noargs::flag("no-audio-device")
        .doc("Disable audio device")
        .take(&mut args)
        .is_present();

    let video_input_device: Option<String> = noargs::opt("video-input-device")
        .doc("Video input device name or ID")
        .example("FaceTime HD Camera")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let resolution: (i32, i32) = noargs::opt("resolution")
        .doc("Video resolution (QVGA/VGA/HD/FHD/4K or WxH, default: VGA)")
        .take(&mut args)
        .present_and_then(|o| parse_resolution(o.value()))?
        .unwrap_or((640, 480));

    let framerate: u32 = noargs::opt("framerate")
        .doc("Video frame rate (1-60, default: 30)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<u32>())?
        .unwrap_or(30);

    let sandstorm = noargs::flag("sandstorm")
        .doc("Generate sandstorm video")
        .take(&mut args)
        .is_present();

    let input_y4m: Option<String> = noargs::opt("input-y4m")
        .doc("Play a Y4M file as video input")
        .example("video.y4m")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("input-y4m: file not found");
            }
            Ok(path)
        })?;

    let input_mp4: Option<String> = noargs::opt("input-mp4")
        .doc("Send pre-encoded video passthrough from an MP4 file")
        .example("video.mp4")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("input-mp4: file not found");
            }
            Ok(path)
        })?;

    let input_wav: Option<String> = noargs::opt("input-wav")
        .doc("Loop a WAV file (PCM 16bit) as audio input")
        .example("audio.wav")
        .take(&mut args)
        .present_and_then(|o| {
            let path = o.value().to_string();
            if !help_mode && !std::path::Path::new(&path).exists() {
                return Err("input-wav: file not found");
            }
            Ok(path)
        })?;

    let video_codec_type: Option<String> = noargs::opt("sora-video-codec-type")
        .doc("Video codec (vp8/vp9/av1/h264/h265)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "vp8" | "vp9" | "av1" | "h264" | "h265" => Ok(o.value().to_string()),
            _ => Err("sora-video-codec-type は vp8/vp9/av1/h264/h265 で指定してください"),
        })?;

    let video_bit_rate: Option<u32> = noargs::opt("sora-video-bit-rate")
        .doc("Video bit rate (kbps)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<u32>())?;

    let sora_video_vp9_params: Option<String> = noargs::opt("sora-video-vp9-params")
        .doc("VP9 video codec parameters (JSON string)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let sora_video_av1_params: Option<String> = noargs::opt("sora-video-av1-params")
        .doc("AV1 video codec parameters (JSON string)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let sora_video_h264_params: Option<String> = noargs::opt("sora-video-h264-params")
        .doc("H.264 video codec parameters (JSON string)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let sora_video_h265_params: Option<String> = noargs::opt("sora-video-h265-params")
        .doc("H.265 video codec parameters (JSON string)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let vp8_encoder: Option<String> = noargs::opt("vp8-encoder")
        .doc("VP8 encoder implementation (internal,cisco_openh264,intel_vpl,nvidia_video_codec,amd_amf)")
        .take(&mut args)
        .present_and_then(|o| parse_video_codec_implementation("vp8-encoder", o.value()))?;

    let vp9_encoder: Option<String> = noargs::opt("vp9-encoder")
        .doc("VP9 encoder implementation (internal,cisco_openh264,intel_vpl,nvidia_video_codec,amd_amf)")
        .take(&mut args)
        .present_and_then(|o| parse_video_codec_implementation("vp9-encoder", o.value()))?;

    let av1_encoder: Option<String> = noargs::opt("av1-encoder")
        .doc("AV1 encoder implementation (internal,cisco_openh264,intel_vpl,nvidia_video_codec,amd_amf)")
        .take(&mut args)
        .present_and_then(|o| parse_video_codec_implementation("av1-encoder", o.value()))?;

    let h264_encoder: Option<String> = noargs::opt("h264-encoder")
        .doc("H.264 encoder implementation (internal,cisco_openh264,intel_vpl,nvidia_video_codec,amd_amf)")
        .take(&mut args)
        .present_and_then(|o| parse_video_codec_implementation("h264-encoder", o.value()))?;

    let h265_encoder: Option<String> = noargs::opt("h265-encoder")
        .doc("H.265 encoder implementation (internal,cisco_openh264,intel_vpl,nvidia_video_codec,amd_amf)")
        .take(&mut args)
        .present_and_then(|o| parse_video_codec_implementation("h265-encoder", o.value()))?;

    let audio: bool = noargs::opt("sora-audio")
        .doc("Enable/disable audio (true/false, default: true)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("sora-audio は true または false で指定してください"),
        })?
        .unwrap_or(true);

    let audio_codec_type: Option<String> = noargs::opt("sora-audio-codec-type")
        .doc("Audio codec (opus)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "opus" => Ok(o.value().to_string()),
            _ => Err("sora-audio-codec-type は opus で指定してください"),
        })?;

    let audio_bit_rate: Option<u32> = noargs::opt("sora-audio-bit-rate")
        .doc("Audio bit rate (kbps)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<u32>())?;

    let data_channels: Option<String> = noargs::opt("sora-data-channels")
        .doc("DataChannel messaging configuration (JSON string)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let data_channel_signaling: Option<bool> = noargs::opt("sora-data-channel-signaling")
        .doc("Use DataChannel for signaling (true/false)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("sora-data-channel-signaling は true または false で指定してください"),
        })?;

    let ignore_disconnect_websocket: Option<bool> = noargs::opt("sora-ignore-disconnect-websocket")
        .doc("Ignore WebSocket disconnection when using DataChannel (true/false)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("sora-ignore-disconnect-websocket は true または false で指定してください"),
        })?;

    let disconnect_wait_timeout: Option<f64> = noargs::opt("sora-disconnect-wait-timeout")
        .doc("Disconnect wait timeout (seconds, default: 5.0)")
        .take(&mut args)
        .present_and_then(|o| o.value().parse::<f64>())?;

    let ice_address_family: Option<IceAddressFamily> = noargs::opt("sora-ice-address-family")
        .doc("Address family of the ICE server URLs notified by Sora (ipv4 / ipv6)")
        .example("ipv4")
        .take(&mut args)
        .present_and_then(|o| {
            IceAddressFamily::parse(o.value())
                .ok_or("sora-ice-address-family は ipv4 または ipv6 で指定してください")
        })?;

    let simulcast: Option<bool> = noargs::opt("sora-simulcast")
        .doc("Enable/disable simulcast (true/false)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("sora-simulcast は true または false で指定してください"),
        })?;

    let simulcast_request_rid: Option<String> = noargs::opt("sora-simulcast-request-rid")
        .doc("Simulcast rid to receive (r0/r1/r2)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let spotlight: Option<bool> = noargs::opt("sora-spotlight")
        .doc("Enable/disable spotlight (true/false)")
        .take(&mut args)
        .present_and_then(|o| match o.value() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("sora-spotlight は true または false で指定してください"),
        })?;

    let spotlight_focus_rid: Option<String> = noargs::opt("sora-spotlight-focus-rid")
        .doc("Spotlight focus rid (r0/r1/r2)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let spotlight_unfocus_rid: Option<String> = noargs::opt("sora-spotlight-unfocus-rid")
        .doc("Spotlight unfocus rid (r0/r1/r2)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))?;

    let scenario: Option<ScenarioType> = noargs::opt("scenario")
        .doc("Scenario type (reconnect)")
        .take(&mut args)
        .present_and_then(|o| {
            ScenarioType::parse(o.value()).ok_or("scenario は reconnect で指定してください")
        })?;

    let help = args.finish()?.unwrap_or_default();

    let role = Role::parse(&role_arg)?;

    // help_mode のときは早期 return: バリデーションは skip し、戻り値の InstanceArgs はダミー値とする
    // (呼び出し側はヘルプテキストのみを参照する想定)
    if !help.is_empty() {
        return Ok((
            InstanceArgs {
                signaling_urls,
                channel_id,
                role,
                client_id,
                bundle_id,
                metadata,
                signaling_notify_metadata,
                vcs,
                vcs_hatch_rate,
                duration,
                repeat_interval,
                max_retry,
                retry_interval,
                no_video_device,
                no_audio_device,
                video_input_device,
                resolution,
                framerate,
                sandstorm,
                input_y4m,
                input_mp4,
                input_wav,
                video_codec_type,
                video_bit_rate,
                // help_mode 用のダミー (コーデックパラメータのパースはバリデーションセクションで実施)
                sora_video_vp9_params: None,
                sora_video_av1_params: None,
                sora_video_h264_params: None,
                sora_video_h265_params: None,
                vp8_encoder,
                vp9_encoder,
                av1_encoder,
                h264_encoder,
                h265_encoder,
                audio,
                audio_codec_type,
                audio_bit_rate,
                data_channels,
                data_channel_signaling,
                ignore_disconnect_websocket,
                disconnect_wait_timeout,
                ice_address_family,
                simulcast,
                simulcast_request_rid,
                spotlight,
                spotlight_focus_rid,
                spotlight_unfocus_rid,
                scenario,
            },
            help,
        ));
    }

    // バリデーション (per-instance)
    if vcs == 0 || vcs > 1000 {
        return Err(ErrorMessage::new("vcs は 1 から 1000 の範囲で指定してください").into());
    }
    if vcs_hatch_rate <= 0.0 {
        return Err(ErrorMessage::new("vcs-hatch-rate は正の数で指定してください").into());
    }
    if framerate == 0 || framerate > 60 {
        return Err(ErrorMessage::new("framerate は 1 から 60 の範囲で指定してください").into());
    }
    // コーデックパラメータの JSON をパースし、対応するコーデック種別の指定と整合することを検証する
    let sora_video_vp9_params = match sora_video_vp9_params.as_deref() {
        Some(json) => parse_video_vp9_params(json)?,
        None => None,
    };
    let sora_video_av1_params = match sora_video_av1_params.as_deref() {
        Some(json) => parse_video_av1_params(json)?,
        None => None,
    };
    let sora_video_h264_params = match sora_video_h264_params.as_deref() {
        Some(json) => parse_video_h264_params(json)?,
        None => None,
    };
    let sora_video_h265_params = match sora_video_h265_params.as_deref() {
        Some(json) => parse_video_h265_params(json)?,
        None => None,
    };
    validate_video_params_codec_type(
        video_codec_type.as_deref(),
        &sora_video_vp9_params,
        &sora_video_av1_params,
        &sora_video_h264_params,
        &sora_video_h265_params,
    )?;
    // ハードウェア系のエンコーダー実装は sora_sdk の features を有効化しないと機能しないため
    // 本バージョンでは利用不可として起動時にエラーにする (C++ 版との差として明示する)
    // 本バージョンで利用できる実装は internal / cisco_openh264 の 2 値のみであり、
    // この一覧を変更するときは main.rs の resolve_video_codec_implementation と同期させること
    for (option_name, value, supports_cisco_openh264) in [
        ("vp8-encoder", vp8_encoder.as_deref(), false),
        ("vp9-encoder", vp9_encoder.as_deref(), false),
        ("av1-encoder", av1_encoder.as_deref(), false),
        ("h264-encoder", h264_encoder.as_deref(), true),
        ("h265-encoder", h265_encoder.as_deref(), false),
    ] {
        if let Some(v) = value {
            if !matches!(v, "internal" | "cisco_openh264") {
                return Err(ErrorMessage::new(format!(
                    "--{option_name} に指定した実装 '{v}' は利用できません (ハードウェアエンコーダーは sora_sdk の機能未対応です)。利用できる実装は internal / cisco_openh264 です"
                ))
                .into());
            }
            // OpenH264 は H.264 エンコーダーのみ提供する (C++ 版と同じ)
            if v == "cisco_openh264" && !supports_cisco_openh264 {
                return Err(ErrorMessage::new(format!(
                    "--{option_name} に指定した実装 'cisco_openh264' は利用できません (OpenH264 は H.264 エンコーダーのみサポートします)"
                ))
                .into());
            }
        }
    }
    // MP4 パススルーはエンコード済み映像をそのまま送るため、エンコーダー実装の指定とは排他にする
    if input_mp4.is_some()
        && (vp8_encoder.is_some()
            || vp9_encoder.is_some()
            || av1_encoder.is_some()
            || h264_encoder.is_some()
            || h265_encoder.is_some())
    {
        return Err(ErrorMessage::new(
            "--input-mp4 と --vp8-encoder 等のエンコーダー実装指定は同時に指定できません",
        )
        .into());
    }
    if sandstorm && input_y4m.is_some() {
        return Err(ErrorMessage::new("--sandstorm と --input-y4m は同時に指定できません").into());
    }
    if video_input_device.is_some() && input_y4m.is_some() {
        return Err(ErrorMessage::new(
            "--video-input-device と --input-y4m は同時に指定できません",
        )
        .into());
    }
    if video_input_device.is_some() && sandstorm {
        return Err(ErrorMessage::new(
            "--video-input-device と --sandstorm は同時に指定できません",
        )
        .into());
    }
    if input_mp4.is_some() && video_input_device.is_some() {
        return Err(ErrorMessage::new(
            "--input-mp4 と --video-input-device は同時に指定できません",
        )
        .into());
    }
    if input_mp4.is_some() && input_y4m.is_some() {
        return Err(ErrorMessage::new("--input-mp4 と --input-y4m は同時に指定できません").into());
    }
    if input_mp4.is_some() && sandstorm {
        return Err(ErrorMessage::new("--input-mp4 と --sandstorm は同時に指定できません").into());
    }
    if no_video_device && video_input_device.is_some() {
        return Err(ErrorMessage::new(
            "--no-video-device と --video-input-device は同時に指定できません",
        )
        .into());
    }
    if no_video_device && input_y4m.is_some() {
        return Err(
            ErrorMessage::new("--no-video-device と --input-y4m は同時に指定できません").into(),
        );
    }
    if no_video_device && sandstorm {
        return Err(
            ErrorMessage::new("--no-video-device と --sandstorm は同時に指定できません").into(),
        );
    }
    if no_video_device && input_mp4.is_some() {
        return Err(
            ErrorMessage::new("--no-video-device と --input-mp4 は同時に指定できません").into(),
        );
    }
    if input_wav.is_some() && no_audio_device {
        return Err(
            ErrorMessage::new("--input-wav と --no-audio-device は同時に指定できません").into(),
        );
    }
    if input_wav.is_some() && !audio {
        return Err(
            ErrorMessage::new("--input-wav 使用時は --sora-audio=false を指定できません").into(),
        );
    }
    if input_mp4.is_some() && video_codec_type.is_none() {
        return Err(ErrorMessage::new(
            "--input-mp4 使用時は --sora-video-codec-type の指定が必須です",
        )
        .into());
    }
    if input_mp4.is_some() && video_bit_rate.is_none() {
        return Err(ErrorMessage::new(
            "--input-mp4 使用時は --sora-video-bit-rate の指定が必須です",
        )
        .into());
    }
    if input_mp4.is_some() && input_wav.is_some() {
        return Err(ErrorMessage::new("--input-mp4 と --input-wav は同時に指定できません").into());
    }

    Ok((
        InstanceArgs {
            signaling_urls,
            channel_id,
            role,
            client_id,
            bundle_id,
            metadata,
            signaling_notify_metadata,
            vcs,
            vcs_hatch_rate,
            duration,
            repeat_interval,
            max_retry,
            retry_interval,
            no_video_device,
            no_audio_device,
            video_input_device,
            resolution,
            framerate,
            sandstorm,
            input_y4m,
            input_mp4,
            input_wav,
            video_codec_type,
            video_bit_rate,
            sora_video_vp9_params,
            sora_video_av1_params,
            sora_video_h264_params,
            sora_video_h265_params,
            vp8_encoder,
            vp9_encoder,
            av1_encoder,
            h264_encoder,
            h265_encoder,
            audio,
            audio_codec_type,
            audio_bit_rate,
            data_channels,
            data_channel_signaling,
            ignore_disconnect_websocket,
            disconnect_wait_timeout,
            ice_address_family,
            simulcast,
            simulcast_request_rid,
            spotlight,
            spotlight_focus_rid,
            spotlight_unfocus_rid,
            scenario,
        },
        help,
    ))
}

/// 純粋関数版のメインパース (単体テスト用、env IO を持たない)
fn parse_args_from_argv(
    program_name: &str,
    common_argv: Vec<String>,
    common_cli_argv: Vec<String>,
    instance_argvs: Vec<Vec<String>>,
    instance_cli_argv: Vec<String>,
) -> Result<(CommonArgs, Vec<InstanceArgs>)> {
    // CommonArgs: テンプレート (JSONC 最上位) + CLI 由来 を後勝ち連結
    let mut common_merged: Vec<String> = Vec::new();
    common_merged.extend(common_argv);
    common_merged.extend(common_cli_argv);
    let (common, _help_common) = parse_common_args(program_name, common_merged)?;

    // InstanceArgs[i]: テンプレート + instances[i] (parse_jsonc_config で焼き込み済み) + CLI 由来 を後勝ち連結
    let mut instances: Vec<InstanceArgs> = Vec::new();
    for argv in instance_argvs.into_iter() {
        let mut merged: Vec<String> = argv;
        merged.extend(instance_cli_argv.clone());
        let (instance, _help_instance) = parse_instance_args(program_name, merged)?;
        instances.push(instance);
    }

    // --h264-encoder cisco_openh264 の指定は OpenH264 ライブラリのロードが必要
    // (capability が登録されないとシグナリング接続後に失敗するため、起動時にエラーにする)
    for instance in &instances {
        if instance.h264_encoder.as_deref() == Some("cisco_openh264") && common.openh264.is_none() {
            return Err(ErrorMessage::new(
                "--h264-encoder に指定した実装 'cisco_openh264' を利用するには --openh264 の指定が必要です",
            )
            .into());
        }
    }

    // --input-mp4 (エンコード済み映像パススルー) と --openh264 の併用は、H.264 エンコーダー
    // 実装が openh264 に上書きされてパススルーが壊れるため、起動時にエラーにする。
    // --openh264 は共通引数 (CommonArgs) なので、インスタンスと共通引数の両方を
    // 参照できる parse_args_from_argv で検証する
    for instance in &instances {
        if instance.input_mp4.is_some() && common.openh264.is_some() {
            return Err(
                ErrorMessage::new("--input-mp4 と --openh264 は同時に指定できません").into(),
            );
        }
    }

    Ok((common, instances))
}

/// `--show-video-codec-capability` の表示対象判定に使う CLI 由来の情報
///
/// 表示は CLI 引数 (`--openh264` / `--input-mp4` / `--sora-role`) のみを参照する。
/// `--config` (JSONC) の設定は対象にしない (CLI の pre-parse で終了するため一致)。
#[derive(Debug, PartialEq)]
struct ShowVideoCodecCapabilityInputs {
    openh264_path: Option<String>,
    input_mp4_path: Option<String>,
    role: Role,
}

/// `--show-video-codec-capability` の表示対象判定に使う情報の探索中に
/// 値欠落を警告する
fn warn_show_capability_missing_value(option_name: &str) {
    rtc_log_warning!("--show-video-codec-capability: {option_name} requires a value");
}

/// argv から `--show-video-codec-capability` の表示対象を抽出する
///
/// `argv[0]` はプログラム名で、走査は 1 番目 (トークン先頭) から開始する。
/// `--openh264` / `--input-mp4` / `--sora-role` は `--key value` と `--key=value` の
/// 両形式に対応する。値が欠ける場合 (空文字・末尾・次のトークンが `--` 始まり) は
/// 警告ログを出して保存せず、表示処理は続行する。この走査は表示専用の pre-parse であり、
/// 通常経路の noargs 検証 (値欠落のエラー化) とは独立する。
fn pre_parse_show_video_codec_capability_inputs(
    argv: &[String],
) -> Result<ShowVideoCodecCapabilityInputs> {
    let mut openh264_path: Option<String> = None;
    let mut input_mp4_path: Option<String> = None;
    let mut role = Role::SendOnly;
    let mut i = 1;
    while i < argv.len() {
        let token = &argv[i];
        let next_value = argv.get(i + 1).filter(|v| !v.starts_with("--"));
        if let Some(value) = token.strip_prefix("--openh264=") {
            if value.is_empty() {
                warn_show_capability_missing_value("--openh264");
            } else {
                openh264_path = Some(value.to_string());
            }
        } else if token == "--openh264" {
            if let Some(value) = next_value {
                openh264_path = Some(value.clone());
                i += 1;
            } else {
                warn_show_capability_missing_value("--openh264");
            }
        } else if let Some(value) = token.strip_prefix("--input-mp4=") {
            if value.is_empty() {
                warn_show_capability_missing_value("--input-mp4");
            } else {
                input_mp4_path = Some(value.to_string());
            }
        } else if token == "--input-mp4" {
            if let Some(value) = next_value {
                input_mp4_path = Some(value.clone());
                i += 1;
            } else {
                warn_show_capability_missing_value("--input-mp4");
            }
        } else if let Some(value) = token.strip_prefix("--sora-role=") {
            role = Role::parse(value)?;
        } else if token == "--sora-role" {
            if let Some(value) = next_value {
                role = Role::parse(value)?;
                i += 1;
            } else {
                warn_show_capability_missing_value("--sora-role");
            }
        }
        i += 1;
    }
    Ok(ShowVideoCodecCapabilityInputs {
        openh264_path,
        input_mp4_path,
        role,
    })
}

/// `--log-level` / JSONC `"log-level"` の文字列を `log::Severity` に変換する
fn parse_log_level_str(value: &str) -> std::result::Result<log::Severity, &'static str> {
    match value {
        "verbose" => Ok(log::Severity::Verbose),
        "info" => Ok(log::Severity::Info),
        "warning" => Ok(log::Severity::Warning),
        "error" => Ok(log::Severity::Error),
        "none" => Ok(log::Severity::None),
        _ => Err("log-level は verbose/info/warning/error/none で指定してください"),
    }
}

/// `--log-suppress` / JSONC `"log-suppress"` の値を抑制パターンの一覧に変換する
///
/// カンマ区切りで指定し、各要素の前後の空白は取り除く (`--sora-signaling-url` と同じ
/// 規則)。空要素はあらゆるメッセージに一致してログを全消ししてしまうため、指定ミスと
/// して弾く。
fn parse_log_suppress_str(value: &str) -> std::result::Result<Vec<String>, &'static str> {
    let mut patterns = Vec::new();
    for element in value.split(',') {
        let pattern = element.trim();
        if pattern.is_empty() {
            return Err("log-suppress の要素が空です (カンマ区切りで指定してください)");
        }
        patterns.push(pattern.to_string());
    }
    Ok(patterns)
}

/// トークン列から最後に現れた `--{name}` の値を取り出す
///
/// `--name=value` と `--name value` の両方に対応する。値欠落は `None` を返す。
fn peek_option_value<'a, I>(tokens: I, name: &str) -> Option<String>
where
    I: IntoIterator<Item = &'a String>,
{
    let key = format!("--{name}");
    let equal_form = format!("{key}=");
    let tokens: Vec<&String> = tokens.into_iter().collect();
    let mut found: Option<String> = None;
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i].as_str();
        if let Some(value) = token.strip_prefix(equal_form.as_str()) {
            found = Some(value.to_string());
            i += 1;
        } else if token == key {
            if let Some(value) = tokens.get(i + 1).filter(|v| !v.starts_with("--")) {
                found = Some((*value).clone());
                i += 2;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    found
}

/// トークン列から最後に現れた `--log-level` の値を取り出す
///
/// 不正値・値欠落は `None` を返す (本パース側でエラーにする)。
fn peek_log_level_from_tokens<'a, I>(tokens: I) -> Option<log::Severity>
where
    I: IntoIterator<Item = &'a String>,
{
    peek_option_value(tokens, "log-level").and_then(|value| parse_log_level_str(&value).ok())
}

/// トークン列から最後に現れた `--log-suppress` の値を取り出す
///
/// 不正値・値欠落は `None` を返す (本パース側でエラーにする)。
fn peek_log_suppress_from_tokens<'a, I>(tokens: I) -> Option<Vec<String>>
where
    I: IntoIterator<Item = &'a String>,
{
    peek_option_value(tokens, "log-suppress").and_then(|value| parse_log_suppress_str(&value).ok())
}

/// JSONC 最上位の値 (`--{name}` に渡す文字列、配列はカンマ結合) を静かに読む
///
/// 文字列でも文字列配列でもない値は `None` を返す (本パース側でエラーにする)。
fn peek_jsonc_option_value(content: &str, name: &str) -> Option<String> {
    let (json, _) = RawJson::parse_jsonc(content).ok()?;
    let root = json.value();
    if root.kind() != JsonValueKind::Object {
        return None;
    }
    let members = root.to_object().ok()?;
    for (key_value, value) in members {
        let key: String = key_value.try_into().ok()?;
        if key != name {
            continue;
        }
        if value.kind() == JsonValueKind::String {
            return value.try_into().ok();
        }
        if value.kind() == JsonValueKind::Array {
            let mut joined = String::new();
            let mut first = true;
            for element in value.to_array().ok()? {
                let s: String = element.try_into().ok()?;
                if !first {
                    joined.push(',');
                }
                joined.push_str(&s);
                first = false;
            }
            return Some(joined);
        }
        return None;
    }
    None
}

/// JSONC 最上位の `"log-level"` だけを静かに読む (ログ出力・警告なし)
fn peek_log_level_from_jsonc(content: &str) -> Option<log::Severity> {
    peek_jsonc_option_value(content, "log-level").and_then(|value| parse_log_level_str(&value).ok())
}

/// JSONC 最上位の `"log-suppress"` だけを静かに読む (ログ出力・警告なし)
fn peek_log_suppress_from_jsonc(content: &str) -> Option<Vec<String>> {
    peek_jsonc_option_value(content, "log-suppress")
        .and_then(|value| parse_log_suppress_str(&value).ok())
}

/// ログ初期化用に CLI / JSONC から読み取ったログ設定
pub(crate) struct PeekedLogConfig {
    /// libwebrtc のデバッグログ閾値 (`--log-level`)
    pub(crate) level: log::Severity,
    /// 抑制するログの部分文字列 (`--log-suppress`)
    pub(crate) suppress: Vec<String>,
}

/// `--config` に指定された JSONC ファイルのパスを取り出す
fn peek_config_path(env_argv: &[String]) -> Option<&str> {
    let mut i = 1;
    while i < env_argv.len() {
        let token = env_argv[i].as_str();
        if token == "--config" {
            return env_argv.get(i + 1).map(|value| value.as_str());
        }
        if let Some(value) = token.strip_prefix("--config=") {
            return Some(value);
        }
        i += 1;
    }
    None
}

/// ログ初期化用に CLI / JSONC からログ設定を覗き見る
///
/// `initialize_logging` は最初のログ出力前に 1 回だけ有効なため、
/// `parse_args()` 内の `rtc_log_*` より前に呼ぶ必要がある。
/// 優先順位は本パースと同じく CLI が JSONC に勝つ。不正値は無視して既定値に落とす
/// (本パース側で同じ不正値をエラーにする)。
pub(crate) fn peek_log_config() -> PeekedLogConfig {
    let env_argv: Vec<String> = std::env::args().collect();
    let cli_level = peek_log_level_from_tokens(env_argv.iter().skip(1));
    let cli_suppress = peek_log_suppress_from_tokens(env_argv.iter().skip(1));

    // CLI にどちらも指定が無ければ --config の JSONC 最上位を静かに読む
    let (jsonc_level, jsonc_suppress) = if cli_level.is_some() && cli_suppress.is_some() {
        (None, None)
    } else {
        match peek_config_path(&env_argv).and_then(|path| std::fs::read_to_string(path).ok()) {
            Some(content) => (
                peek_log_level_from_jsonc(&content),
                peek_log_suppress_from_jsonc(&content),
            ),
            None => (None, None),
        }
    };

    PeekedLogConfig {
        level: cli_level.or(jsonc_level).unwrap_or(log::Severity::Info),
        suppress: cli_suppress.or(jsonc_suppress).unwrap_or_default(),
    }
}

/// プロセス入口の引数パース
///
/// 1. env から `--config` / `--help` / `--version` / `--show-video-codec-capability` を pre-parse
/// 2. JSONC をロードして `JsoncConfig` を構築
/// 3. 残り CLI 引数を CommonArgs / InstanceArgs 用に分割
/// 4. `parse_args_from_argv()` に流す
pub(crate) fn parse_args() -> Result<(CommonArgs, Vec<InstanceArgs>, Option<String>)> {
    let env_argv: Vec<String> = std::env::args().collect();
    let program_name = env_argv.first().cloned().unwrap_or_default();

    // pre-parse: --version / --help / --show-video-codec-capability を 1 度走査して検出する
    let mut want_version = false;
    let mut want_help = false;
    let mut want_show_video_codec_capability = false;
    for token in env_argv.iter().skip(1) {
        if token == "--version" {
            want_version = true;
        } else if token == "--help" || token == "-h" {
            want_help = true;
        } else if token == "--show-video-codec-capability" {
            want_show_video_codec_capability = true;
        }
    }
    if want_version {
        rtc_log_info!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }

    // --show-video-codec-capability は C++ 版 zakuro と同様に config 処理より前で表示して終了する
    // (通常のパース経路だと必須の --sora-signaling-url 等が検証されてしまい、
    // 単独起動 `zakuro --show-video-codec-capability` が成立しないため)
    // --help 指定時はヘルプ表示を優先する (C++ 版も CLI11 のヘルプで終了するため一致)
    // なおこの経路は通常の引数検証 (未知引数・値欠落のエラー化・--config の存在確認) を
    // 行わない。C++ 版は CLI11 が先に全引数を検証するため後続の挙動差として doc に明記する。
    if want_show_video_codec_capability && !want_help {
        let inputs = pre_parse_show_video_codec_capability_inputs(&env_argv)?;

        let mut capabilities: Vec<Box<dyn VideoCodecCapability>> =
            SoraConnectionContextConfig::default().video_codec_capabilities;

        // MP4 パススルー (読み込み失敗時は表示対象から除外する)。
        // 登録順は run_zakuro_instance (MP4 → OpenH264 → Nop) と揃える。
        if let Some(path) = inputs.input_mp4_path {
            match Mp4SampleReader::new(&path) {
                Ok(reader) => capabilities.push(Box::new(reader.passthrough_capability())),
                Err(e) => {
                    rtc_log_warning!("Failed to open MP4 file for capability display: {e}");
                }
            }
        }
        // OpenH264 のロードに失敗した場合は表示対象から除外する (表示は続行する)
        if let Some(path) = inputs.openh264_path {
            match crate::openh264_video_codec::load_openh264_library(&path) {
                Ok(lib) => capabilities.push(Box::new(
                    crate::openh264_video_codec::Openh264VideoCodecCapability::new(lib),
                )),
                Err(e) => {
                    rtc_log_warning!("Failed to load OpenH264 library for capability display: {e}");
                }
            }
        }
        // 受信ロール指定時は受信映像を廃棄する NopVideoDecoder を表示する
        if inputs.role.wants_recv() {
            capabilities.push(Box::new(
                crate::nop_video_decoder::NopVideoDecoderCapability,
            ));
        }

        crate::video_codec_capability::show_video_codec_capability(capabilities);
    }

    // pre-parse: --config を取り出して env から除外する (`split_cli_argv()` に渡さない)
    let mut config_path: Option<String> = None;
    let mut cli_after_config: Vec<String> = Vec::new();
    let mut iter = env_argv.iter().skip(1).peekable();
    while let Some(token) = iter.next() {
        if token == "--config" {
            if let Some(value) = iter.next() {
                config_path = Some(value.clone());
            } else {
                return Err(ErrorMessage::new("--config requires a value").into());
            }
            continue;
        }
        if let Some(value) = token.strip_prefix("--config=") {
            config_path = Some(value.to_string());
            continue;
        }
        // --help / -h / --version は help/version 処理で消費したので argv から除外する
        if token == "--help" || token == "-h" || token == "--version" {
            continue;
        }
        cli_after_config.push(token.clone());
    }

    // JSONC をロード
    let JsoncConfig {
        common_argv,
        instance_argvs,
    } = if let Some(ref path) = config_path {
        load_jsonc_config(path)?
    } else {
        JsoncConfig {
            common_argv: Vec::new(),
            instance_argvs: vec![Vec::new()],
        }
    };

    // --help モード時は CommonArgs / InstanceArgs それぞれをヘルプ生成用 argv で構築する。
    // parse_*_args 内で noargs::HELP_FLAG.take_help() が help_mode を立て、finish() が
    // ヘルプテキストを返す。戻り値の CommonArgs / InstanceArgs は使わず help テキストのみ表示する。
    if want_help {
        let (_common, common_help) = parse_common_args(&program_name, vec!["--help".to_string()])?;
        let (_instance, instance_help) =
            parse_instance_args(&program_name, vec!["--help".to_string()])?;
        print!("{common_help}");
        print!("{instance_help}");
        std::process::exit(0);
    }

    // CLI 引数を CommonArgs / InstanceArgs 用に分割
    let (common_cli_argv, instance_cli_argv) = split_cli_argv(cli_after_config)?;

    let (common, instances) = parse_args_from_argv(
        &program_name,
        common_argv,
        common_cli_argv,
        instance_argvs,
        instance_cli_argv,
    )?;

    Ok((common, instances, config_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小限の有効な instance を組み立てるためのテンプレート argv 末尾用
    fn minimal_sora_argv() -> Vec<String> {
        vec![
            "--sora-signaling-url".into(),
            "wss://example.com/".into(),
            "--sora-channel-id".into(),
            "ch".into(),
            "--sora-role".into(),
            "sendonly".into(),
        ]
    }

    #[test]
    fn parse_jsonc_config_without_instances_uses_template_only() {
        // instances キーが無い JSONC は 1 インスタンス分のテンプレートとして扱う (後方互換)
        let content = r#"{
            "vcs": 5,
            "sora": {
                "signaling-url": "wss://example.com/",
                "channel-id": "ch",
                "role": "sendonly"
            }
        }"#;
        let cfg = parse_jsonc_config(content).expect("有効な JSONC のパースに失敗してはならない");
        assert!(cfg.common_argv.is_empty(), "common_argv は空であるべき");
        assert_eq!(
            cfg.instance_argvs.len(),
            1,
            "instances 無しは 1 件扱いになるべき"
        );
        assert!(
            cfg.instance_argvs[0]
                .iter()
                .any(|s| s == "--sora-signaling-url"),
            "sora.signaling-url が --sora-signaling-url に展開されていない"
        );
    }

    #[test]
    fn parse_jsonc_config_with_two_instances_carries_template_to_each() {
        // テンプレートで vcs=5、instances[1] で vcs=10 を上書き
        let content = r#"{
            "instance-hatch-rate": 2.0,
            "vcs": 5,
            "instances": [
                { "sora": { "signaling-url": "wss://a/", "channel-id": "a", "role": "sendonly" } },
                { "vcs": 10, "sora": { "signaling-url": "wss://b/", "channel-id": "b", "role": "recvonly" } }
            ]
        }"#;
        let cfg = parse_jsonc_config(content).expect("有効な JSONC のパースに失敗してはならない");
        assert_eq!(
            cfg.common_argv,
            vec!["--instance-hatch-rate".to_string(), "2.0".to_string()],
            "common_argv に instance-hatch-rate が反映されていない"
        );
        assert_eq!(cfg.instance_argvs.len(), 2, "instance 数が 2 でない");
        // 1 つ目はテンプレートの vcs=5 を継承し、独自の上書きは無い
        assert!(
            cfg.instance_argvs[0]
                .windows(2)
                .any(|w| w[0] == "--vcs" && w[1] == "5"),
            "instances[0] のテンプレート vcs=5 が継承されていない"
        );
        // 2 つ目はテンプレート vcs=5 の後に vcs=10 が追加され、noargs の後勝ちで 10 になる
        let last_vcs = cfg.instance_argvs[1]
            .windows(2)
            .filter(|w| w[0] == "--vcs")
            .map(|w| w[1].clone())
            .next_back()
            .expect("instances[1] に vcs が無い");
        assert_eq!(last_vcs, "10", "instances[1] の vcs 上書きが効いていない");
    }

    #[test]
    fn parse_jsonc_config_with_signaling_url_array_joins_with_comma() {
        // sora.signaling-url が配列の場合はカンマ結合
        let content = r#"{
            "instances": [
                { "sora": { "signaling-url": ["wss://a/", "wss://b/"], "channel-id": "c", "role": "sendonly" } }
            ]
        }"#;
        let cfg = parse_jsonc_config(content).expect("配列の signaling-url のパースに失敗");
        let url = cfg.instance_argvs[0]
            .windows(2)
            .find(|w| w[0] == "--sora-signaling-url")
            .map(|w| w[1].clone())
            .expect("--sora-signaling-url が無い");
        assert_eq!(url, "wss://a/,wss://b/", "配列がカンマ結合されていない");
    }

    #[test]
    fn parse_jsonc_config_rejects_common_key_inside_instance() {
        // instances[i] 内に CommonArgs キーがあるとエラー
        let content = r#"{
            "instances": [
                { "http-host": "0.0.0.0", "sora": { "signaling-url": "wss://a/", "channel-id": "c", "role": "sendonly" } }
            ]
        }"#;
        let err = parse_jsonc_config(content)
            .expect_err("CommonArgs キーが instances 内にあるのを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("http-host"),
            "エラーメッセージに 'http-host' が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_jsonc_config_rejects_flat_sora_key_inside_instance() {
        // instances[i] 直下に `sora-` プレフィックスのフラットキーがあるとエラー
        let content = r#"{
            "instances": [
                { "sora-channel-id": "c", "sora": { "signaling-url": "wss://a/", "channel-id": "c", "role": "sendonly" } }
            ]
        }"#;
        let err = parse_jsonc_config(content)
            .expect_err("instances 内のフラット sora キーを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("sora-channel-id"),
            "エラーメッセージに 'sora-channel-id' が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_jsonc_config_rejects_empty_instances() {
        // instances が空配列ならエラー
        let content = r#"{
            "instances": []
        }"#;
        let err = parse_jsonc_config(content).expect_err("空の instances を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("1 から 64"),
            "エラーメッセージに範囲指示が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_jsonc_config_rejects_non_object_sora() {
        // sora キーが Object 以外ならエラー
        let content = r#"{
            "instances": [
                { "sora": "wss://example.com/" }
            ]
        }"#;
        let err = parse_jsonc_config(content).expect_err("Object 以外の sora を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("'sora' must be a JSON object"),
            "エラーメッセージが期待形式でない: {msg}"
        );
    }

    #[test]
    fn parse_jsonc_config_rejects_config_key_recursion() {
        // config キーが JSONC 内にあるとエラー (再帰ロード防止)
        let content = r#"{
            "config": "other.jsonc",
            "instances": [
                { "sora": { "signaling-url": "wss://a/", "channel-id": "c", "role": "sendonly" } }
            ]
        }"#;
        let err = parse_jsonc_config(content).expect_err("config キーを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("config"),
            "エラーメッセージに config の語が無い: {msg}"
        );
    }

    #[test]
    fn parse_jsonc_config_boolean_expands_to_flag_or_omit() {
        // boolean true はフラグ単体に、false はキー無視に展開される
        let content = r#"{
            "insecure": true,
            "instances": [
                { "no-video-device": true, "no-audio-device": false, "sora": { "signaling-url": "wss://a/", "channel-id": "c", "role": "sendonly" } }
            ]
        }"#;
        let cfg = parse_jsonc_config(content).expect("有効な JSONC のパースに失敗");
        assert!(
            cfg.common_argv.iter().any(|s| s == "--insecure"),
            "insecure=true がフラグ単体に展開されていない"
        );
        assert!(
            cfg.instance_argvs[0]
                .iter()
                .any(|s| s == "--no-video-device"),
            "no-video-device=true がフラグ単体に展開されていない"
        );
        assert!(
            !cfg.instance_argvs[0]
                .iter()
                .any(|s| s == "--no-audio-device"),
            "no-audio-device=false が誤って展開されている"
        );
    }

    #[test]
    fn parse_args_from_argv_three_layer_override_works() {
        // テンプレート (instance_argvs[0] 先頭) で vcs=10
        // CLI 由来 (instance_cli_argv 末尾) で vcs=20
        // 期待: 連結順序 [program, ...instance_argvs[0], ...instance_cli_argv] で noargs 後勝ち → vcs=20
        let common_argv: Vec<String> = vec!["--instance-hatch-rate".into(), "1.0".into()];
        let common_cli_argv: Vec<String> = Vec::new();
        let mut tpl: Vec<String> = minimal_sora_argv();
        tpl.extend(["--vcs".into(), "10".into()]);
        let instance_argvs = vec![tpl];
        let instance_cli_argv: Vec<String> = vec!["--vcs".into(), "20".into()];

        let (_common, instances) = parse_args_from_argv(
            "zakuro",
            common_argv,
            common_cli_argv,
            instance_argvs,
            instance_cli_argv,
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(instances.len(), 1, "instance 数が 1 でない");
        assert_eq!(
            instances[0].vcs, 20,
            "CLI 由来の vcs=20 がテンプレートの vcs=10 を上書きできていない"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_non_positive_instance_hatch_rate() {
        // instance-hatch-rate が 0 以下ならエラー
        let common_argv: Vec<String> = vec!["--instance-hatch-rate".into(), "0".into()];
        let instance_argvs = vec![minimal_sora_argv()];
        let err = parse_args_from_argv(
            "zakuro",
            common_argv,
            Vec::new(),
            instance_argvs,
            Vec::new(),
        )
        .expect_err("instance-hatch-rate=0 を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("instance-hatch-rate"),
            "エラーメッセージに instance-hatch-rate が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_invalid_vcs() {
        // 各 instance の vcs が 0 または 1001 以上ならエラー
        let mut tpl = minimal_sora_argv();
        tpl.extend(["--vcs".into(), "0".into()]);
        let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
            .expect_err("vcs=0 を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("vcs"),
            "エラーメッセージに vcs が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_non_positive_vcs_hatch_rate() {
        // 各 instance の vcs_hatch_rate が 0 以下ならエラー
        let mut tpl = minimal_sora_argv();
        tpl.extend(["--vcs-hatch-rate".into(), "0".into()]);
        let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
            .expect_err("vcs-hatch-rate=0 を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("vcs-hatch-rate"),
            "エラーメッセージに vcs-hatch-rate が含まれていない: {msg}"
        );
    }

    // ---- Parquet 系引数のテスト ----

    /// Parquet 引数を含む argv を CommonArgs 用に組み立てる
    /// (instance 側は最小限の sora argv を別途用意する)
    fn common_parquet_argv(dir: &str, interval: &str, no_output: bool) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        if !dir.is_empty() {
            v.push("--parquet-output-dir".into());
            v.push(dir.into());
        }
        if !interval.is_empty() {
            v.push("--parquet-interval".into());
            v.push(interval.into());
        }
        if no_output {
            v.push("--no-parquet-output".into());
        }
        v
    }

    #[test]
    fn parquet_output_dir_defaults_to_current_directory() {
        // --parquet-output-dir 未指定時はカレントディレクトリ "." になる
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(
            common.parquet_output_dir, ".",
            "未指定時はカレントディレクトリになるべき"
        );
    }

    #[test]
    fn parquet_interval_defaults_to_one_second() {
        // --parquet-interval 未指定時は 1.0 になる
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(common.parquet_interval, 1.0, "未指定時は 1.0 になるべき");
    }

    #[test]
    fn parquet_no_output_flag_parses() {
        // --no-parquet-output 単独フラグのパース
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            common_parquet_argv("", "", true),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert!(
            common.no_parquet_output,
            "no_parquet_output が true になるべき"
        );
    }

    #[test]
    fn parquet_interval_boundary_values_accepted() {
        // 0.1 と 86400 は inclusive 範囲なので受け入れる
        let dir = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let dir_str = dir.to_string_lossy().to_string();
        for &val in &["0.1", "86400"] {
            let (common, _instances) = parse_args_from_argv(
                "zakuro",
                common_parquet_argv(&dir_str, val, false),
                Vec::new(),
                vec![minimal_sora_argv()],
                Vec::new(),
            )
            .unwrap_or_else(|_| panic!("parquet-interval={val} は受け入れられるべき"));
            assert_eq!(
                common.parquet_interval.to_string(),
                val,
                "parquet-interval={val} が正しくパースされていない"
            );
        }
    }

    #[test]
    fn parquet_interval_out_of_range_rejected() {
        // 0.099 と 86400.1 は範囲外なのでエラー
        let dir = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let dir_str = dir.to_string_lossy().to_string();
        for &val in &["0.099", "86400.1"] {
            let err = parse_args_from_argv(
                "zakuro",
                common_parquet_argv(&dir_str, val, false),
                Vec::new(),
                vec![minimal_sora_argv()],
                Vec::new(),
            )
            .expect_err(&format!("parquet-interval={val} は拒否されるべき"));
            let msg = format!("{err}");
            assert!(
                msg.contains("parquet-interval"),
                "エラーメッセージに parquet-interval が含まれていない: {msg}"
            );
        }
    }

    #[test]
    fn parquet_output_dir_missing_rejected() {
        // 存在しないディレクトリはエラー
        let dir = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let missing = dir.join("does-not-exist");
        let missing_str = missing.to_string_lossy().to_string();
        let err = parse_args_from_argv(
            "zakuro",
            common_parquet_argv(&missing_str, "", false),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect_err("存在しないディレクトリを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("parquet-output-dir"),
            "エラーメッセージに parquet-output-dir が含まれていない: {msg}"
        );
    }

    #[test]
    fn parquet_no_output_skips_directory_validation() {
        // --no-parquet-output 指定時はディレクトリ存在検証をスキップする
        let dir = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let missing = dir.join("does-not-exist");
        let missing_str = missing.to_string_lossy().to_string();
        // 存在しないディレクトリ + --no-parquet-output はエラーにならない
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            common_parquet_argv(&missing_str, "", true),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("--no-parquet-output 時はディレクトリ検証をスキップするべき");
        assert!(
            common.no_parquet_output,
            "no_parquet_output が true になるべき"
        );
    }

    #[test]
    fn is_common_key_includes_parquet_keys() {
        // is_common_key に Parquet 系 3 キーが含まれている
        assert!(is_common_key("parquet-output-dir"));
        assert!(is_common_key("parquet-interval"));
        assert!(is_common_key("no-parquet-output"));
    }

    #[test]
    fn is_flag_includes_no_parquet_output() {
        // is_flag に --no-parquet-output が含まれている
        assert!(is_flag("no-parquet-output"));
    }

    #[test]
    fn is_common_key_includes_show_video_codec_capability() {
        // is_common_key に show-video-codec-capability が含まれている
        assert!(is_common_key("show-video-codec-capability"));
    }

    #[test]
    fn is_flag_includes_show_video_codec_capability() {
        // is_flag に --show-video-codec-capability が含まれている
        assert!(is_flag("show-video-codec-capability"));
    }

    // ---- --show-video-codec-capability の pre-parse ----

    /// トークン列 (先頭はプログラム名) を argv (`Vec<String>`) へ変換する
    fn to_argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn show_capability_inputs_reads_space_and_equal_forms() {
        // `--key value` 形式と `--key=value` 形式の両方を取り込める
        let argv = to_argv(&[
            "zakuro",
            "--show-video-codec-capability",
            "--openh264",
            "/tmp/libopenh264.dylib",
            "--input-mp4=/tmp/video.mp4",
            "--sora-role",
            "recvonly",
        ]);
        let inputs = pre_parse_show_video_codec_capability_inputs(&argv)
            .expect("有効な argv の走査に失敗してはならない");
        assert_eq!(
            inputs,
            ShowVideoCodecCapabilityInputs {
                openh264_path: Some("/tmp/libopenh264.dylib".into()),
                input_mp4_path: Some("/tmp/video.mp4".into()),
                role: Role::RecvOnly,
            }
        );
    }

    #[test]
    fn show_capability_inputs_rejects_invalid_role() {
        // --sora-role の不正値は通常経路と同じくエラーになる (sora_sdk の Role::parse に委ねる)
        let argv = to_argv(&["zakuro", "--sora-role=invalid"]);
        assert!(
            pre_parse_show_video_codec_capability_inputs(&argv).is_err(),
            "不正なロールを許容してはならない"
        );
    }

    #[test]
    fn show_capability_inputs_ignores_option_like_value() {
        // 値が `--` 始まりのオプションである場合はトークンを値として取り込まない
        let argv = to_argv(&["zakuro", "--openh264", "--input-mp4", "/tmp/video.mp4"]);
        let inputs = pre_parse_show_video_codec_capability_inputs(&argv)
            .expect("有効な argv の走査に失敗してはならない");
        assert_eq!(
            inputs.openh264_path, None,
            "値欠落の --openh264 を保存しない"
        );
        assert_eq!(
            inputs.input_mp4_path.as_deref(),
            Some("/tmp/video.mp4"),
            "--openh264 の値として --input-mp4 を誤採用しない"
        );
    }

    #[test]
    fn show_capability_inputs_skips_missing_value_and_continues() {
        // 末尾で値が欠けるオプションは保存せず (警告のみ)、以降の走査は続行する
        let argv = to_argv(&["zakuro", "--sora-role", "sendrecv", "--openh264"]);
        let inputs = pre_parse_show_video_codec_capability_inputs(&argv)
            .expect("値欠落を警告のみで走査を続行するべき");
        assert_eq!(inputs.role, Role::SendRecv);
        assert_eq!(inputs.openh264_path, None);
    }

    #[test]
    fn split_cli_argv_routes_parquet_keys_to_common() {
        // --parquet-output-dir (値付き) と --no-parquet-output (フラグ) が common 側に振り分けられる
        let dir = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let dir_str = dir.to_string_lossy().to_string();
        let cli: Vec<String> = vec![
            "--parquet-output-dir".into(),
            dir_str.clone(),
            "--no-parquet-output".into(),
            "--vcs".into(),
            "5".into(),
        ];
        let (common, instance) = split_cli_argv(cli).expect("正常な CLI は分割できること");
        assert!(
            common
                .windows(2)
                .any(|w| w[0] == "--parquet-output-dir" && w[1] == dir_str),
            "common 側に --parquet-output-dir が振り分けられていない"
        );
        assert!(
            common.iter().any(|s| s == "--no-parquet-output"),
            "common 側に --no-parquet-output が振り分けられていない"
        );
        assert!(
            instance.windows(2).any(|w| w[0] == "--vcs" && w[1] == "5"),
            "instance 側に --vcs が振り分けられていない"
        );
    }

    #[test]
    fn dedupe_argv_last_wins_parquet_output_dir() {
        // --parquet-output-dir が複数登場した場合は後勝ち
        let dir1 = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let dir2 = tempfile::TempDir::new()
            .expect("一時ディレクトリの作成に失敗")
            .keep();
        let dir1_str = dir1.to_string_lossy().to_string();
        let dir2_str = dir2.to_string_lossy().to_string();
        let argv: Vec<String> = vec![
            "--parquet-output-dir".into(),
            dir1_str.clone(),
            "--parquet-output-dir".into(),
            dir2_str.clone(),
        ];
        let deduped = dedupe_argv_last_wins(argv);
        // 後勝ちで dir2 だけ残る
        let dirs: Vec<&String> = deduped
            .windows(2)
            .filter(|w| w[0] == "--parquet-output-dir")
            .map(|w| &w[1])
            .collect();
        assert_eq!(dirs.len(), 1, "重複除去後に 1 件だけ残るべき");
        assert_eq!(dirs[0], &dir2_str, "後勝ちで dir2 が残るべき");
    }

    // ---- バリデーション改善: 新規テスト ----

    #[test]
    fn empty_signaling_url_array_is_rejected() {
        let content = r#"{"sora":{"signaling-url":[]}}"#;
        let result = parse_jsonc_config(content);
        assert!(result.is_err(), "signaling-url 空配列はエラーになること");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("signaling-url に空の配列は指定できません"),
            "signaling-url 空配列のエラーメッセージが含まれること"
        );
    }

    #[test]
    fn vcs_followed_by_flag_is_rejected() {
        let cli: Vec<String> = vec!["--vcs".into(), "--sandstorm".into()];
        let result = split_cli_argv(cli);
        assert!(result.is_err(), "--vcs --sandstorm はエラーになること");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("-- で始まる別オプション"),
            "値の誤消費のエラーメッセージが含まれること"
        );
    }

    #[test]
    fn no_video_device_excludes_all_sources() {
        let content = r#"{"sora":{"signaling-url":"wss://example.com","channel-id":"ch","role":"sendonly"},"no-video-device":true,"video-input-device":"cam"}"#;
        let result = parse_jsonc_config(content);
        let config = result.expect("JSONC パース成功");
        let argv = &config.instance_argvs[0];
        // parse_instance_args で --no-video-device --video-input-device cam が衝突検出される
        let res = parse_instance_args("zakuro", argv.clone());
        assert!(
            res.is_err(),
            "no_video_device と video_input_device の排他エラーが発生すること"
        );
    }

    #[test]
    fn sandstorm_false_warns_about_template_override() {
        // テスト用の JSONC: テンプレートは sandstorm=false を上書き不可能なのでログが出る
        let content = r#"{"sandstorm":false,"sora":{"signaling-url":"wss://example.com","channel-id":"ch","role":"sendonly"}}"#;
        // 警告ログが出るがエラーにはならない
        let result = parse_jsonc_config(content);
        assert!(
            result.is_ok(),
            "sandstorm=false はエラーにならず警告ログのみ"
        );
    }

    #[test]
    fn env_var_substitution_is_rejected() {
        let content = r#"{"sora":{"signaling-url":"${SIGNALING_URL}"}}"#;
        let result = parse_jsonc_config(content);
        assert!(result.is_err(), "${{...}} 環境変数置換はエラーになること");
        assert!(
            result.unwrap_err().to_string().contains("環境変数置換"),
            "環境変数置換のエラーメッセージが含まれること"
        );
    }

    // ---- log-level ----

    #[test]
    fn log_level_defaults_to_info_when_unspecified() {
        // --log-level 未指定時は Severity::Info (現行ハードコード互換)
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("最小 argv のパースに失敗してはならない");
        assert_eq!(
            common.log_level,
            log::Severity::Info,
            "未指定時の log_level は Info であるべき"
        );
    }

    #[test]
    fn log_level_accepts_each_valid_value() {
        // CLI の各許容値を Severity に対応付ける
        let cases = [
            ("verbose", log::Severity::Verbose),
            ("info", log::Severity::Info),
            ("warning", log::Severity::Warning),
            ("error", log::Severity::Error),
            ("none", log::Severity::None),
        ];
        for (value, expected) in cases {
            let (common, _instances) = parse_args_from_argv(
                "zakuro",
                vec!["--log-level".into(), value.into()],
                Vec::new(),
                vec![minimal_sora_argv()],
                Vec::new(),
            )
            .unwrap_or_else(|e| panic!("--log-level {value} のパースに失敗: {e}"));
            assert_eq!(
                common.log_level, expected,
                "--log-level {value} の Severity が一致しない"
            );
        }
    }

    #[test]
    fn log_level_rejects_invalid_values() {
        // 大文字・未知語・数値文字列は拒否し、エラーメッセージを固定文言にする
        for value in ["debug", "", "INFO", "0"] {
            let err = parse_args_from_argv(
                "zakuro",
                vec!["--log-level".into(), value.into()],
                Vec::new(),
                vec![minimal_sora_argv()],
                Vec::new(),
            )
            .expect_err(&format!("不正値 '{value}' を許容してはならない"));
            let msg = format!("{err}");
            assert!(
                msg.contains("log-level は verbose/info/warning/error/none で指定してください"),
                "不正値 '{value}' のエラーメッセージが一致しない: {msg}"
            );
        }
    }

    #[test]
    fn is_common_key_includes_log_level() {
        // is_common_key に log-level が含まれること
        assert!(is_common_key("log-level"));
    }

    #[test]
    fn peek_log_level_from_tokens_takes_last_valid_value() {
        // 複数指定時は最後の有効値を採用する (本パースの last-wins と揃える)
        let tokens = vec![
            "--log-level".to_string(),
            "info".to_string(),
            "--log-level".to_string(),
            "warning".to_string(),
        ];
        assert_eq!(
            peek_log_level_from_tokens(&tokens),
            Some(log::Severity::Warning),
            "最後の --log-level を採用すべき"
        );
    }

    #[test]
    fn peek_log_level_from_tokens_ignores_invalid_value() {
        // 不正値は覗き見では無視し、本パース側でエラーにする
        let tokens = vec!["--log-level".to_string(), "DEBUG".to_string()];
        assert_eq!(
            peek_log_level_from_tokens(&tokens),
            None,
            "不正値は peek では None になるべき"
        );
    }

    #[test]
    fn peek_log_level_from_jsonc_reads_top_level_string() {
        // JSONC 最上位の文字列 log-level を静かに読めること
        let content = r#"{ "log-level": "error", "instances": [] }"#;
        assert_eq!(
            peek_log_level_from_jsonc(content),
            Some(log::Severity::Error),
            "JSONC の log-level=error を読めるべき"
        );
    }

    #[test]
    fn peek_log_level_from_jsonc_ignores_numeric() {
        // 数値は本パースで拒否するため peek でも採用しない
        let content = r#"{ "log-level": 2 }"#;
        assert_eq!(
            peek_log_level_from_jsonc(content),
            None,
            "数値の log-level は peek では None になるべき"
        );
    }

    #[test]
    fn split_cli_argv_routes_log_level_to_common() {
        // --log-level は値付きオプションとして common 側へ振り分ける
        let cli: Vec<String> = vec![
            "--log-level".into(),
            "warning".into(),
            "--vcs".into(),
            "5".into(),
        ];
        let (common, instance) = split_cli_argv(cli).expect("正常な CLI は分割できること");
        assert!(
            common
                .windows(2)
                .any(|w| w[0] == "--log-level" && w[1] == "warning"),
            "common 側に --log-level が振り分けられていない"
        );
        assert!(
            instance.windows(2).any(|w| w[0] == "--vcs" && w[1] == "5"),
            "instance 側に --vcs が振り分けられていない"
        );
    }

    #[test]
    fn jsonc_top_level_log_level_is_accepted() {
        // JSONC 最上位の "log-level" は CommonArgs に載る
        let content = r#"{
            "log-level": "warning",
            "sora": {
                "signaling-url": "wss://example.com/",
                "channel-id": "ch",
                "role": "sendonly"
            }
        }"#;
        let cfg = parse_jsonc_config(content).expect("有効な JSONC のパースに失敗してはならない");
        assert_eq!(
            cfg.common_argv,
            vec!["--log-level".to_string(), "warning".to_string()],
            "common_argv に log-level が反映されていない"
        );
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            cfg.common_argv,
            Vec::new(),
            cfg.instance_argvs,
            Vec::new(),
        )
        .expect("JSONC 由来の log-level のパースに失敗してはならない");
        assert_eq!(
            common.log_level,
            log::Severity::Warning,
            "JSONC の log-level=warning が Severity::Warning になるべき"
        );
    }

    #[test]
    fn jsonc_numeric_log_level_is_rejected() {
        // JSONC に数値を書いた場合は push_kv 経由で "2" になり、列挙値チェックで拒否される
        let content = r#"{
            "log-level": 2,
            "sora": {
                "signaling-url": "wss://example.com/",
                "channel-id": "ch",
                "role": "sendonly"
            }
        }"#;
        let cfg = parse_jsonc_config(content).expect("数値 log-level の JSONC 展開自体は成功する");
        let err = parse_args_from_argv(
            "zakuro",
            cfg.common_argv,
            Vec::new(),
            cfg.instance_argvs,
            Vec::new(),
        )
        .expect_err("数値の log-level を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("log-level は verbose/info/warning/error/none で指定してください"),
            "数値 log-level のエラーメッセージが一致しない: {msg}"
        );
    }

    #[test]
    fn jsonc_rejects_log_level_inside_instance() {
        // instances[i] 内の "log-level" は common キー禁止エラーになる
        let content = r#"{
            "instances": [
                {
                    "log-level": "warning",
                    "sora": {
                        "signaling-url": "wss://a/",
                        "channel-id": "c",
                        "role": "sendonly"
                    }
                }
            ]
        }"#;
        let err = parse_jsonc_config(content)
            .expect_err("CommonArgs キーが instances 内にあるのを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("log-level"),
            "エラーメッセージに 'log-level' が含まれていない: {msg}"
        );
    }

    // ---- ログ抑制パターン (--log-suppress) ----

    /// `--log-suppress` はカンマ区切りで、要素の前後の空白を取り除くこと
    #[test]
    fn parse_log_suppress_str_splits_and_trims() {
        let patterns =
            parse_log_suppress_str(" Failed to lookup send time , Packet buffer fully flushed. ")
                .expect("カンマ区切りの抑制パターンを受理すべき");
        assert_eq!(
            patterns,
            vec![
                "Failed to lookup send time".to_string(),
                "Packet buffer fully flushed.".to_string(),
            ],
            "前後の空白を取り除いた 2 件になるべき"
        );
    }

    /// `--log-suppress` の空要素は指定ミスとして拒否すること
    #[test]
    fn parse_log_suppress_str_rejects_empty_element() {
        // 空文字列はあらゆるメッセージに一致し、ログを全消ししてしまう
        assert!(parse_log_suppress_str("").is_err(), "空の指定は拒否すべき");
        assert!(
            parse_log_suppress_str("foo,").is_err(),
            "末尾カンマの空要素は拒否すべき"
        );
        assert!(
            parse_log_suppress_str(",foo").is_err(),
            "先頭カンマの空要素は拒否すべき"
        );
        assert!(
            parse_log_suppress_str("foo, ,bar").is_err(),
            "空白のみの要素は拒否すべき"
        );
    }

    /// トークン列から最後の `--log-suppress` を採用し、`--log-suppress=` 形式も読めること
    #[test]
    fn peek_log_suppress_from_tokens_reads_last_value() {
        let tokens = vec![
            "--log-suppress".to_string(),
            "first".to_string(),
            "--log-suppress=second,third".to_string(),
        ];
        assert_eq!(
            peek_log_suppress_from_tokens(&tokens),
            Some(vec!["second".to_string(), "third".to_string()]),
            "最後の --log-suppress を採用すべき"
        );
    }

    /// 不正な `--log-suppress` は peek では無視すること
    #[test]
    fn peek_log_suppress_from_tokens_ignores_invalid_value() {
        let empty = vec!["--log-suppress".to_string(), "".to_string()];
        assert_eq!(
            peek_log_suppress_from_tokens(&empty),
            None,
            "空要素のみの指定は peek では None になるべき"
        );
        let missing = vec!["--log-suppress".to_string()];
        assert_eq!(
            peek_log_suppress_from_tokens(&missing),
            None,
            "値欠落は peek では None になるべき"
        );
    }

    /// JSONC の文字列 / 配列を抑制パターンとして静かに読めること
    #[test]
    fn peek_log_suppress_from_jsonc_reads_string_and_array() {
        let string_form = r#"{ "log-suppress": "foo,bar" }"#;
        assert_eq!(
            peek_log_suppress_from_jsonc(string_form),
            Some(vec!["foo".to_string(), "bar".to_string()]),
            "JSONC の文字列をカンマで分割すべき"
        );
        let array_form = r#"{ "log-suppress": ["foo", "bar"] }"#;
        assert_eq!(
            peek_log_suppress_from_jsonc(array_form),
            Some(vec!["foo".to_string(), "bar".to_string()]),
            "JSONC の配列をカンマ結合して分割すべき"
        );
    }

    /// 文字列でも配列でもない `"log-suppress"` は peek では無視すること
    #[test]
    fn peek_log_suppress_from_jsonc_ignores_non_string() {
        let content = r#"{ "log-suppress": 2 }"#;
        assert_eq!(
            peek_log_suppress_from_jsonc(content),
            None,
            "数値の log-suppress は peek では None になるべき"
        );
    }

    /// JSONC 最上位の `"log-suppress"` 配列がカンマ結合で common_argv に載ること
    #[test]
    fn jsonc_log_suppress_array_is_comma_joined() {
        let content = r#"{
            "log-suppress": ["Failed to lookup send time", "Packet buffer fully flushed."],
            "sora": {
                "signaling-url": "wss://example.com/",
                "channel-id": "ch",
                "role": "sendonly"
            }
        }"#;
        let cfg = parse_jsonc_config(content).expect("有効な JSONC のパースに失敗してはならない");
        assert_eq!(
            cfg.common_argv,
            vec![
                "--log-suppress".to_string(),
                "Failed to lookup send time,Packet buffer fully flushed.".to_string(),
            ],
            "common_argv に log-suppress がカンマ結合で載っていない"
        );
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            cfg.common_argv,
            Vec::new(),
            cfg.instance_argvs,
            Vec::new(),
        )
        .expect("JSONC 由来の log-suppress のパースに失敗してはならない");
        assert_eq!(
            common.log_suppress,
            vec![
                "Failed to lookup send time".to_string(),
                "Packet buffer fully flushed.".to_string(),
            ],
            "JSONC の log-suppress が抑制パターンに反映されていない"
        );
    }

    /// JSONC の `"log-suppress"` が配列の要素に文字列以外を許さないこと
    #[test]
    fn jsonc_log_suppress_rejects_non_string_element() {
        let content = r#"{ "log-suppress": ["foo", 2] }"#;
        let err = parse_jsonc_config(content).expect_err("数値要素を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("log-suppress の要素は文字列で指定してください"),
            "要素の型エラーメッセージが一致しない: {msg}"
        );
    }

    /// instances[i] 内の `"log-suppress"` は common キー禁止エラーになること
    #[test]
    fn jsonc_rejects_log_suppress_inside_instance() {
        let content = r#"{
            "instances": [
                {
                    "log-suppress": ["foo"],
                    "sora": {
                        "signaling-url": "wss://a/",
                        "channel-id": "c",
                        "role": "sendonly"
                    }
                }
            ]
        }"#;
        let err = parse_jsonc_config(content)
            .expect_err("CommonArgs キーが instances 内にあるのを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("log-suppress"),
            "エラーメッセージに 'log-suppress' が含まれていない: {msg}"
        );
    }

    /// CLI の `--log-suppress` が CommonArgs に載ること
    #[test]
    fn parse_args_from_argv_reads_log_suppress() {
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            vec![
                "--log-suppress".to_string(),
                "transport_feedback_adapter.cc,Packet buffer fully flushed.".to_string(),
            ],
            vec![vec![
                "--sora-signaling-url".to_string(),
                "wss://example.com/".to_string(),
                "--sora-channel-id".to_string(),
                "ch".to_string(),
                "--sora-role".to_string(),
                "sendonly".to_string(),
            ]],
            Vec::new(),
        )
        .expect("CLI の --log-suppress のパースに失敗してはならない");
        assert_eq!(
            common.log_suppress,
            vec![
                "transport_feedback_adapter.cc".to_string(),
                "Packet buffer fully flushed.".to_string(),
            ],
            "CLI の log-suppress が抑制パターンに反映されていない"
        );
    }

    /// `is_common_key` に log-suppress が含まれること
    #[test]
    fn is_common_key_includes_log_suppress() {
        assert!(is_common_key("log-suppress"));
    }

    /// `--log-suppress` を CLI から common 側へ振り分けること
    #[test]
    fn split_cli_argv_routes_log_suppress_to_common() {
        let cli: Vec<String> = vec![
            "--log-suppress".into(),
            "foo".into(),
            "--vcs".into(),
            "5".into(),
        ];
        let (common, instance) = split_cli_argv(cli).expect("正常な CLI は分割できること");
        assert!(
            common
                .windows(2)
                .any(|w| w[0] == "--log-suppress" && w[1] == "foo"),
            "common 側に --log-suppress が振り分けられていない"
        );
        assert!(
            instance.windows(2).any(|w| w[0] == "--vcs" && w[1] == "5"),
            "instance 側に --vcs が振り分けられていない"
        );
    }

    // ---- コーデックエンコーダー実装指定 (--vp8-encoder 等) ----

    #[test]
    fn video_codec_implementation_accepts_cpp_compatible_values() {
        // C++ 版 zakuro の video_codec_implementation_map と同じ 5 値を小文字で受理する
        for value in [
            "internal",
            "cisco_openh264",
            "intel_vpl",
            "nvidia_video_codec",
            "amd_amf",
        ] {
            let parsed = parse_video_codec_implementation("vp8-encoder", value)
                .unwrap_or_else(|e| panic!("有効な値 '{value}' を拒否してはならない: {e}"));
            assert_eq!(parsed, value, "値 '{value}' がそのまま返るべき");
        }
    }

    #[test]
    fn video_codec_implementation_rejects_lowercase_only_violations() {
        // 大文字の値は拒否する (未知値の拒否は video_codec_implementation_rejects_unknown_value が確認する)
        let err = parse_video_codec_implementation("vp8-encoder", "INTEL_VPL")
            .expect_err("大文字を許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("vp8-encoder"),
            "エラーメッセージにオプション名が含まれていない: {msg}"
        );
        assert!(
            msg.contains("internal/cisco_openh264/intel_vpl/nvidia_video_codec/amd_amf"),
            "許容値を列挙したエラーメッセージが必要: {msg}"
        );
    }

    #[test]
    fn video_codec_implementation_rejects_unknown_value() {
        // 未知値は拒否する
        let err = parse_video_codec_implementation("h264-encoder", "jpeg")
            .expect_err("未知の実装名を許容してはならない");
        assert!(err.to_string().contains("h264-encoder"));
    }

    #[test]
    fn parse_args_from_argv_accepts_internal_encoder_implementation() {
        // --vp8-encoder internal は InstanceArgs に反映される
        let mut tpl = minimal_sora_argv();
        tpl.extend(["--vp8-encoder".into(), "internal".into()]);
        let (_common, instances) =
            parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
                .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(
            instances[0].vp8_encoder.as_deref(),
            Some("internal"),
            "vp8_encoder に internal が反映されるべき"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_hardware_encoder_implementation() {
        // ハードウェア系の実装は sora_sdk の機能未対応のため拒否する
        for (key, value) in [
            ("vp8-encoder", "intel_vpl"),
            ("vp9-encoder", "nvidia_video_codec"),
            ("av1-encoder", "amd_amf"),
            ("h264-encoder", "intel_vpl"),
            ("h265-encoder", "nvidia_video_codec"),
        ] {
            let mut tpl = minimal_sora_argv();
            tpl.extend([format!("--{key}"), value.into()]);
            let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
                .expect_err(&format!("{key}={value} を許容してはならない"));
            let msg = err.to_string();
            assert!(
                msg.contains(key),
                "エラーメッセージにオプション名 '{key}' が含まれていない: {msg}"
            );
            assert!(
                msg.contains("利用できません"),
                "エラーメッセージに『利用できません』の文言が含まれていない: {msg}"
            );
        }
    }

    #[test]
    fn parse_args_from_argv_rejects_encoder_implementation_with_input_mp4() {
        // --input-mp4 はエンコード済み映像パススルーのためエンコーダー実装指定と排他
        // 引数パースの存在チェックはファイル内容を参照しないので、実在するダミー MP4 を指定すれば
        // 存在チェックを通過して排他検証に到達する (存在しないファイルでは排他検証は検証できない)
        // 排他検証の文言はエンコーダー実装側を実際の指定名では挙げず `--vp8-encoder 等` の汎用表記になる
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let mp4 = dir.path().join("video.mp4");
        std::fs::write(&mp4, b"dummy").expect("一時 MP4 ファイルの書き込みに失敗");
        let mut tpl = minimal_sora_argv();
        tpl.extend([
            "--input-mp4".into(),
            mp4.to_string_lossy().to_string(),
            "--sora-video-codec-type".into(),
            "h264".into(),
            "--sora-video-bit-rate".into(),
            "1000".into(),
            "--h264-encoder".into(),
            "internal".into(),
        ]);
        let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
            .expect_err("--input-mp4 との併用を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains(
                "--input-mp4 と --vp8-encoder 等のエンコーダー実装指定は同時に指定できません"
            ),
            "エラーメッセージに排他検証の文言が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_input_mp4_with_openh264() {
        // --input-mp4 (エンコード済みパススルー) と --openh264 の併用は、
        // H.264 エンコーダー実装が openh264 に上書きされてパススルーが壊れるため排他
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let mp4 = dir.path().join("video.mp4");
        std::fs::write(&mp4, b"dummy").expect("一時 MP4 ファイルの書き込みに失敗");
        let lib = dir.path().join("libopenh264.dylib");
        std::fs::write(&lib, b"dummy").expect("一時 OpenH264 ライブラリの書き込みに失敗");
        let mut tpl = minimal_sora_argv();
        tpl.extend([
            "--input-mp4".into(),
            mp4.to_string_lossy().to_string(),
            "--sora-video-codec-type".into(),
            "h264".into(),
            "--sora-video-bit-rate".into(),
            "1000".into(),
        ]);
        let err = parse_args_from_argv(
            "zakuro",
            vec!["--openh264".into(), lib.to_string_lossy().to_string()],
            Vec::new(),
            vec![tpl],
            Vec::new(),
        )
        .expect_err("--input-mp4 と --openh264 の併用を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("--input-mp4"),
            "エラーメッセージに --input-mp4 が含まれていない: {msg}"
        );
        assert!(
            msg.contains("--openh264"),
            "エラーメッセージに --openh264 が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_accepts_input_mp4_without_openh264() {
        // --input-mp4 単独指定は従来どおり受理される
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let mp4 = dir.path().join("video.mp4");
        std::fs::write(&mp4, b"dummy").expect("一時 MP4 ファイルの書き込みに失敗");
        let mut tpl = minimal_sora_argv();
        tpl.extend([
            "--input-mp4".into(),
            mp4.to_string_lossy().to_string(),
            "--sora-video-codec-type".into(),
            "h264".into(),
            "--sora-video-bit-rate".into(),
            "1000".into(),
        ]);
        let (_common, instances) =
            parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
                .expect("--input-mp4 単独指定は受理されるべき");
        assert!(
            instances[0].input_mp4.is_some(),
            "input_mp4 が反映されるべき"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_input_mp4_with_input_wav() {
        // --input-mp4 の MP4 音声再生と --input-wav の音声入力はどちらを使うか
        // 曖昧になるため同時指定は起動時エラーにする
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let mp4 = dir.path().join("video.mp4");
        std::fs::write(&mp4, b"dummy").expect("一時 MP4 ファイルの書き込みに失敗");
        let wav = dir.path().join("audio.wav");
        std::fs::write(&wav, b"dummy").expect("一時 WAV ファイルの書き込みに失敗");
        let mut tpl = minimal_sora_argv();
        tpl.extend([
            "--input-mp4".into(),
            mp4.to_string_lossy().to_string(),
            "--sora-video-codec-type".into(),
            "h264".into(),
            "--sora-video-bit-rate".into(),
            "1000".into(),
            "--input-wav".into(),
            wav.to_string_lossy().to_string(),
        ]);
        let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
            .expect_err("--input-mp4 と --input-wav の併用を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("--input-mp4"),
            "エラーメッセージに --input-mp4 が含まれていない: {msg}"
        );
        assert!(
            msg.contains("--input-wav"),
            "エラーメッセージに --input-wav が含まれていない: {msg}"
        );
    }

    #[test]
    fn fdk_aac_lib_parses_as_common_arg() {
        // --fdk-aac-lib が CommonArgs に反映される
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let lib = dir.path().join("libfdk-aac.so.2");
        std::fs::write(&lib, b"dummy").expect("一時 FDK AAC ライブラリの書き込みに失敗");
        let lib_str = lib.to_string_lossy().to_string();
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            vec!["--fdk-aac-lib".into(), lib_str.clone()],
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("--fdk-aac-lib 指定は受理されるべき");
        assert_eq!(
            common.fdk_aac_lib.as_deref(),
            Some(lib_str.as_str()),
            "--fdk-aac-lib の値が CommonArgs に反映されるべき"
        );
    }

    #[test]
    fn fdk_aac_lib_missing_file_rejected() {
        // 存在しないライブラリパスは --openh264 と同じく起動時エラーになる
        let err = parse_args_from_argv(
            "zakuro",
            vec!["--fdk-aac-lib".into(), "/nonexistent/libfdk-aac.so".into()],
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect_err("存在しない --fdk-aac-lib のパスを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("fdk-aac-lib"),
            "エラーメッセージに fdk-aac-lib が含まれていない: {msg}"
        );
    }

    #[test]
    fn is_common_key_includes_fdk_aac_lib() {
        // fdk-aac-lib は CommonArgs のキーである
        assert!(is_common_key("fdk-aac-lib"));
    }

    #[test]
    fn jsonc_fdk_aac_lib_expands_to_common_args() {
        // JSONC 最上位の fdk-aac-lib が --fdk-aac-lib に展開されて
        // CommonArgs に反映される (--openh264 と同じ共通引数として使える)
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let lib = dir.path().join("libfdk-aac.so.2");
        std::fs::write(&lib, b"dummy").expect("一時 FDK AAC ライブラリの書き込みに失敗");
        let lib_str = lib.to_string_lossy().to_string();
        let content = format!(
            r#"{{
                "fdk-aac-lib": "{lib_str}",
                "instances": [
                    {{ "sora": {{ "signaling-url": "wss://a/", "channel-id": "c", "role": "sendonly" }} }}
                ]
            }}"#
        );
        let cfg = parse_jsonc_config(&content)
            .expect("fdk-aac-lib を含む JSONC のパースに失敗してはならない");
        let idx = cfg
            .common_argv
            .iter()
            .position(|s| s == "--fdk-aac-lib")
            .expect("--fdk-aac-lib が common_argv に展開されるべき");
        assert_eq!(
            cfg.common_argv[idx + 1],
            lib_str,
            "fdk-aac-lib の値が common_argv に反映されるべき"
        );
    }

    #[test]
    fn jsonc_fdk_aac_lib_inside_instance_rejected() {
        // instances[i] 内に共通引数を書くとエラー (既存の common key 規則どおり)
        let content = r#"{
            "instances": [
                {
                    "fdk-aac-lib": "/nonexistent/libfdk-aac.so",
                    "sora": { "signaling-url": "wss://a/", "channel-id": "c", "role": "sendonly" }
                }
            ]
        }"#;
        let err = parse_jsonc_config(content)
            .expect_err("instances 内の fdk-aac-lib を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("fdk-aac-lib"),
            "エラーメッセージに fdk-aac-lib が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_cisco_openh264_for_non_h264_codec() {
        // cisco_openh264 は H.264 エンコーダーのみ提供するため、他コーデックへの指定は拒否する
        for key in ["vp8-encoder", "vp9-encoder", "av1-encoder", "h265-encoder"] {
            let mut tpl = minimal_sora_argv();
            tpl.extend([format!("--{key}"), "cisco_openh264".into()]);
            let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
                .expect_err(&format!("{key}=cisco_openh264 を許容してはならない"));
            let msg = err.to_string();
            assert!(
                msg.contains("H.264"),
                "OpenH264 が H.264 のみに対応する旨が含まれていない: {msg}"
            );
        }
    }

    #[test]
    fn split_cli_argv_routes_encoder_implementation_keys_to_instance() {
        // --vp8-encoder はインスタンス側の値付きオプションとして振り分けられる
        let cli: Vec<String> = vec!["--vp8-encoder".into(), "internal".into()];
        let (common, instance) = split_cli_argv(cli).expect("正常な CLI は分割できること");
        assert!(common.is_empty(), "common 側には振り分けられないべき");
        assert!(
            instance
                .windows(2)
                .any(|w| w[0] == "--vp8-encoder" && w[1] == "internal"),
            "instance 側に --vp8-encoder が振り分けられていない"
        );
    }

    #[test]
    fn parse_args_from_argv_requires_openh264_for_cisco_openh264_encoder() {
        // --h264-encoder cisco_openh264 は --openh264 の指定が無いと起動時エラーになる
        let mut tpl = minimal_sora_argv();
        tpl.extend(["--h264-encoder".into(), "cisco_openh264".into()]);
        let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
            .expect_err("--openh264 未指定の cisco_openh264 指定を許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("--openh264"),
            "エラーメッセージに --openh264 の案内が含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_accepts_cisco_openh264_encoder_with_openh264() {
        // --h264-encoder cisco_openh264 は --openh264 が指定されていれば受理する
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let lib = dir.path().join("libopenh264.dylib");
        std::fs::write(&lib, b"dummy").expect("一時ファイルの書き込みに失敗");
        let mut tpl = minimal_sora_argv();
        tpl.extend(["--h264-encoder".into(), "cisco_openh264".into()]);
        let (_common, instances) = parse_args_from_argv(
            "zakuro",
            vec!["--openh264".into(), lib.to_string_lossy().to_string()],
            Vec::new(),
            vec![tpl],
            Vec::new(),
        )
        .expect("--openh264 指定時の cisco_openh264 は受理されるべき");
        assert_eq!(
            instances[0].h264_encoder.as_deref(),
            Some("cisco_openh264"),
            "h264_encoder に cisco_openh264 が反映されるべき"
        );
    }

    // ---- コーデックパラメータ (--sora-video-*-params) ----

    #[test]
    fn parse_video_vp9_params_accepts_valid_json() {
        let params = parse_video_vp9_params(r#"{ "profile_id": 0 }"#)
            .expect("VP9 パラメータのパースに失敗")
            .expect("profile_id が指定されているため Some のべき");
        assert_eq!(params.profile_id, Some(0), "profile_id が反映されるべき");
    }

    #[test]
    fn parse_video_vp9_params_rejects_unknown_key() {
        let err = parse_video_vp9_params(r#"{ "profile_idd": 0 }"#)
            .expect_err("未知キーを許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("未知のキー"),
            "未知キーのエラーメッセージが含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_video_vp9_params_rejects_out_of_range_profile_id() {
        let err = parse_video_vp9_params(r#"{ "profile_id": 4 }"#)
            .expect_err("profile_id=4 を許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("0 から 3"),
            "範囲のエラーメッセージが含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_video_vp9_params_rejects_wrong_type() {
        let err = parse_video_vp9_params(r#"{ "profile_id": "0" }"#)
            .expect_err("文字列の profile_id を許容してはならない");
        assert!(err.to_string().contains("整数"));
    }

    #[test]
    fn parse_params_rejects_float_negative_and_overflow() {
        // float / 負数 / u32 overflow は全て整数として拒否される (厳密な型チェック)
        for bad in [
            r#"{ "profile_id": 0.5 }"#,
            r#"{ "profile_id": -1 }"#,
            r#"{ "profile_id": 4294967296 }"#,
        ] {
            let err =
                parse_video_vp9_params(bad).expect_err(&format!("{bad} を許容してはならない"));
            assert!(
                err.to_string().contains("整数"),
                "整数エラーメッセージが必要: {bad}"
            );
        }
    }

    #[test]
    fn parse_params_accepts_empty_object() {
        // 空オブジェクトは None (params なし) に正規化して許可する
        let params = parse_video_vp9_params("{}").expect("空オブジェクトは許容されるべき");
        assert_eq!(params, None, "空オブジェクトは None に正規化されるべき");
    }

    #[test]
    fn parse_params_rejects_duplicate_key() {
        // 重複キーは挙動が不定になるため拒否する
        let err = parse_video_vp9_params(r#"{ "profile_id": 1, "profile_id": 2 }"#)
            .expect_err("重複キーを許容してはならない");
        assert!(err.to_string().contains("重複"));
    }

    #[test]
    fn parse_video_av1_params_accepts_valid_json() {
        let params = parse_video_av1_params(r#"{ "profile": 0, "level_idx": 5, "tier": 0 }"#)
            .expect("AV1 パラメータのパースに失敗")
            .expect("キーが指定されているため Some のべき");
        assert_eq!(params.profile, Some(0));
        assert_eq!(params.level_idx, Some(5));
        assert_eq!(params.tier, Some(0));
    }

    #[test]
    fn parse_video_av1_params_rejects_out_of_range_values() {
        for (key, value) in [("profile", "3"), ("level_idx", "32"), ("tier", "2")] {
            let json = format!(r#"{{ "{key}": {value} }}"#);
            let err = parse_video_av1_params(&json)
                .expect_err(&format!("{key}={value} を許容してはならない"));
            assert!(err.to_string().contains(key), "{key} のエラーが出ていない");
        }
    }

    #[test]
    fn parse_video_h264_params_accepts_valid_json() {
        let params =
            parse_video_h264_params(r#"{ "profile_level_id": "42e01f", "b_frame": true }"#)
                .expect("H.264 パラメータのパースに失敗")
                .expect("キーが指定されているため Some のべき");
        assert_eq!(params.profile_level_id.as_deref(), Some("42e01f"));
        assert_eq!(params.b_frame, Some(true));
    }

    #[test]
    fn parse_video_h264_params_rejects_wrong_b_frame_type() {
        let err = parse_video_h264_params(r#"{ "b_frame": "true" }"#)
            .expect_err("文字列の b_frame を許容してはならない");
        assert!(err.to_string().contains("true または false"));
    }

    #[test]
    fn parse_video_h265_params_accepts_valid_json() {
        let params = parse_video_h265_params(
            r#"{ "profile_id": 1, "tier_flag": 0, "tx_mode": "SRST", "b_frame": false }"#,
        )
        .expect("H.265 パラメータのパースに失敗")
        .expect("キーが指定されているため Some のべき");
        assert_eq!(params.profile_id, Some(1));
        assert_eq!(params.tier_flag, Some(0));
        assert_eq!(params.tx_mode.as_deref(), Some("SRST"));
        assert_eq!(params.b_frame, Some(false));
    }

    #[test]
    fn parse_video_h265_params_rejects_unexpected_tx_mode() {
        let valid = parse_video_h265_params(r#"{ "tx_mode": "MRMT" }"#)
            .expect("MRMT は正当な送信モードであるべき")
            .expect("tx_mode が指定されているため Some のべき");
        assert_eq!(valid.tx_mode.as_deref(), Some("MRMT"));
        let err = parse_video_h265_params(r#"{ "tx_mode": "INVALID" }"#)
            .expect_err("不正な tx_mode を許容してはならない");
        assert!(err.to_string().contains("SRST/MRST/MRMT"));
    }

    #[test]
    fn parse_video_h265_params_rejects_level_id() {
        // level_id は sora_sdk の文字列型での保持と Sora サーバーの整数検証が一致しないため未対応
        let err = parse_video_h265_params(r#"{ "level_id": "120" }"#)
            .expect_err("level_id の指定を許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("level_id") && msg.contains("サポートされていません"),
            "level_id の未対応エラーメッセージが含まれていない: {msg}"
        );
    }

    #[test]
    fn parse_params_json_rejects_invalid_json() {
        let err =
            parse_video_vp9_params("{not json}").expect_err("不正な JSON を許容してはならない");
        assert!(err.to_string().contains("JSON が不正"));
    }

    #[test]
    fn parse_params_json_rejects_non_object() {
        let err = parse_video_vp9_params(r#"[1, 2]"#).expect_err("配列を許容してはならない");
        assert!(err.to_string().contains("JSON オブジェクト"));
    }

    #[test]
    fn validate_video_params_codec_type_requires_matching_codec_type() {
        // コーデックパラメータ指定に codec type がなければエラー
        let vp9 = Some(VideoVP9Params::default());
        let err = validate_video_params_codec_type(None, &vp9, &None, &None, &None)
            .expect_err("codec type 未指定を許容してはならない");
        assert!(err.to_string().contains("vp9"));

        // codec type が不一致でもエラー
        let err = validate_video_params_codec_type(Some("h264"), &vp9, &None, &None, &None)
            .expect_err("codec type 不一致を許容してはならない");
        let msg = err.to_string();
        assert!(msg.contains("vp9") && msg.contains("h264"));
    }

    #[test]
    fn validate_video_params_codec_type_reports_first_mismatch_first() {
        // 複数の params を指定した場合は固定順 (vp9 → av1 → h264 → h265) で最初の不一致を報告する
        let vp9 = Some(VideoVP9Params::default());
        let av1 = Some(VideoAV1Params::default());
        let err = validate_video_params_codec_type(Some("vp9"), &vp9, &av1, &None, &None)
            .expect_err("codec type 不一致を許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("sora-video-av1-params") && msg.contains("vp9"),
            "vp9 コード種別に対して最初に不一致になる av1 params のエラーが必要: {msg}"
        );
    }

    #[test]
    fn parse_args_from_argv_parses_video_params() {
        // codec type 指定 + params で VideoVP9Params が InstanceArgs に反映される
        let mut tpl = minimal_sora_argv();
        tpl.extend([
            "--sora-video-codec-type".into(),
            "vp9".into(),
            "--sora-video-vp9-params".into(),
            r#"{ "profile_id": 2 }"#.into(),
        ]);
        let (_common, instances) =
            parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
                .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(
            instances[0]
                .sora_video_vp9_params
                .as_ref()
                .and_then(|p| p.profile_id),
            Some(2),
            "vp9 params が反映されるべき"
        );
    }

    #[test]
    fn parse_args_from_argv_rejects_params_without_codec_type() {
        // codec type 未指定で params を指定すると起動時エラー
        let mut tpl = minimal_sora_argv();
        tpl.extend([
            "--sora-video-vp9-params".into(),
            r#"{ "profile_id": 2 }"#.into(),
        ]);
        let err = parse_args_from_argv("zakuro", Vec::new(), Vec::new(), vec![tpl], Vec::new())
            .expect_err("codec type 未指定の params 指定を許容してはならない");
        let msg = err.to_string();
        assert!(
            msg.contains("sora-video-codec-type") && msg.contains("vp9"),
            "エラーメッセージが期待と異なる: {msg}"
        );
    }

    #[test]
    fn split_cli_argv_routes_video_params_to_instance() {
        // --sora-video-vp9-params は instance 側の値付きオプションとして振り分けられる
        let cli: Vec<String> = vec![
            "--sora-video-vp9-params".into(),
            r#"{ "profile_id": 0 }"#.into(),
        ];
        let (common, instance) = split_cli_argv(cli).expect("正常な CLI は分割できること");
        assert!(common.is_empty());
        assert!(
            instance
                .windows(2)
                .any(|w| w[0] == "--sora-video-vp9-params" && w[1].contains("profile_id")),
            "instance 側に params が振り分けられていない"
        );
    }

    #[test]
    fn sora_mode_still_requires_signaling_url() {
        let argv = to_argv(&["--sora-channel-id", "ch", "--sora-role", "sendonly"]);
        let err =
            parse_instance_args("zakuro", argv).expect_err("必須引数の欠落を許容してはならない");
        assert!(
            err.to_string().contains("--sora-signaling-url"),
            "エラーメッセージが期待と異なる: {err}"
        );

        let argv = to_argv(&["--sora-signaling-url", "wss://example.com/"]);
        let err =
            parse_instance_args("zakuro", argv).expect_err("必須引数の欠落を許容してはならない");
        assert!(
            err.to_string().contains("--sora-channel-id"),
            "エラーメッセージが期待と異なる: {err}"
        );
    }

    // ---- サマリ出力のテスト ----

    #[test]
    fn summary_json_defaults_to_none() {
        // --summary-json 未指定時はファイルを書かない (None)
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(common.summary_json, None, "未指定時は None になるべき");
    }

    #[test]
    fn summary_json_parses() {
        let dir = tempfile::TempDir::new().expect("一時ディレクトリの作成に失敗");
        let path = dir.path().join("summary.json");
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            vec!["--summary-json".into(), path.to_string_lossy().to_string()],
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(
            common.summary_json.as_deref(),
            Some(path.to_string_lossy().as_ref()),
            "指定したパスがそのまま入るべき"
        );
    }

    #[test]
    fn summary_json_rejects_missing_directory() {
        // 出力先のディレクトリが存在しない場合は起動時にエラーにする
        let err = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            vec![
                "--summary-json".into(),
                "/nonexistent-dir/summary.json".into(),
            ],
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect_err("存在しないディレクトリを許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("summary-json"),
            "エラーメッセージに summary-json が含まれていない: {msg}"
        );
    }

    // ---- しきい値のテスト ----

    /// しきい値の 3 引数を含む argv を組み立てる
    fn common_threshold_argv(success_rate: &str, p95: &str, stalled: &str) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for (name, value) in [
            ("--threshold-success-rate", success_rate),
            ("--threshold-connect-time-p95-ms", p95),
            ("--threshold-stalled", stalled),
        ] {
            if !value.is_empty() {
                v.push(name.into());
                v.push(value.into());
            }
        }
        v
    }

    #[test]
    fn thresholds_default_to_none() {
        // 未指定時は判定しない (すべて None)
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(
            common.threshold_success_rate, None,
            "未指定時は None になるべき"
        );
        assert_eq!(
            common.threshold_connect_time_p95_ms, None,
            "未指定時は None になるべき"
        );
        assert_eq!(common.threshold_stalled, None, "未指定時は None になるべき");
    }

    #[test]
    fn thresholds_parse() {
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            common_threshold_argv("0.99", "3000", "2"),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(
            common.threshold_success_rate,
            Some(0.99),
            "成功接続率の下限が入るべき"
        );
        assert_eq!(
            common.threshold_connect_time_p95_ms,
            Some(3000.0),
            "所要時間の上限が入るべき"
        );
        assert_eq!(common.threshold_stalled, Some(2), "停止数の上限が入るべき");
    }

    #[test]
    fn threshold_success_rate_rejects_out_of_range() {
        // 0.0 から 1.0 の範囲外は起動時にエラーにする
        for value in ["-0.1", "1.5"] {
            let err = parse_args_from_argv(
                "zakuro",
                Vec::new(),
                common_threshold_argv(value, "", ""),
                vec![minimal_sora_argv()],
                Vec::new(),
            )
            .err()
            .unwrap_or_else(|| panic!("threshold-success-rate={value} を許容してはならない"));
            let msg = format!("{err}");
            assert!(
                msg.contains("threshold-success-rate"),
                "エラーメッセージに threshold-success-rate が含まれていない: {msg}"
            );
        }
    }

    #[test]
    fn threshold_connect_time_rejects_non_positive() {
        // 0 以下は起動時にエラーにする
        let err = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            common_threshold_argv("", "0", ""),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect_err("threshold-connect-time-p95-ms=0 を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("threshold-connect-time-p95-ms"),
            "エラーメッセージに threshold-connect-time-p95-ms が含まれていない: {msg}"
        );
    }

    #[test]
    fn threshold_stalled_rejects_negative() {
        let err = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            common_threshold_argv("", "", "-1"),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect_err("threshold-stalled=-1 を許容してはならない");
        let msg = format!("{err}");
        assert!(
            msg.contains("threshold-stalled"),
            "エラーメッセージに threshold-stalled が含まれていない: {msg}"
        );
    }

    #[test]
    fn jsonc_accepts_threshold_keys() {
        // JSONC の最上位でもしきい値を指定できる
        let content = r#"{
            "vcs": 1,
            "threshold-success-rate": 0.99,
            "threshold-connect-time-p95-ms": 3000,
            "threshold-stalled": 2,
            "sora": {
                "signaling-url": "wss://example.com/",
                "channel-id": "ch",
                "role": "sendonly"
            }
        }"#;
        let (common, _instances) =
            validate_jsonc_config_str(content).expect("有効な JSONC のパースに失敗してはならない");
        assert_eq!(
            common.threshold_success_rate,
            Some(0.99),
            "成功接続率のしきい値が入るべき"
        );
        assert_eq!(
            common.threshold_connect_time_p95_ms,
            Some(3000.0),
            "所要時間のしきい値が入るべき"
        );
        assert_eq!(
            common.threshold_stalled,
            Some(2),
            "停止数のしきい値が入るべき"
        );
    }

    #[test]
    fn threshold_warmup_defaults_to_zero() {
        // 未指定時は除外しない (短い試験で判定対象が 0 本になるのを避ける)
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            Vec::new(),
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(common.threshold_warmup, 0.0, "未指定時は 0 になるべき");
    }

    #[test]
    fn threshold_warmup_parses() {
        let (common, _instances) = parse_args_from_argv(
            "zakuro",
            Vec::new(),
            vec!["--threshold-warmup".into(), "10".into()],
            vec![minimal_sora_argv()],
            Vec::new(),
        )
        .expect("有効な argv のパースに失敗してはならない");
        assert_eq!(common.threshold_warmup, 10.0, "除外期間が入るべき");
    }

    #[test]
    fn threshold_warmup_rejects_out_of_range() {
        // 負の数と 86400 秒より大きい値は起動時にエラーにする
        for value in ["-1", "86401"] {
            let err = parse_args_from_argv(
                "zakuro",
                Vec::new(),
                vec!["--threshold-warmup".into(), value.into()],
                vec![minimal_sora_argv()],
                Vec::new(),
            )
            .err()
            .unwrap_or_else(|| panic!("threshold-warmup={value} を許容してはならない"));
            let msg = format!("{err}");
            assert!(
                msg.contains("threshold-warmup"),
                "エラーメッセージに threshold-warmup が含まれていない: {msg}"
            );
        }
    }

    #[test]
    fn jsonc_accepts_threshold_warmup_key() {
        let content = r#"{
            "vcs": 1,
            "threshold-warmup": 10,
            "sora": {
                "signaling-url": "wss://example.com/",
                "channel-id": "ch",
                "role": "sendonly"
            }
        }"#;
        let (common, _instances) =
            validate_jsonc_config_str(content).expect("有効な JSONC のパースに失敗してはならない");
        assert_eq!(
            common.threshold_warmup, 10.0,
            "JSONC から除外期間が入るべき"
        );
    }
}
