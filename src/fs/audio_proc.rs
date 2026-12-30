use super::source_ua::get_source_user_agent;
use crate::error::{AppError, AppResult};
use bytes::Buf;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType};
use lofty::probe::Probe;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::io::{self, Seek};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{ChildStdout, Command};

pub const DEFAULT_WAVEFORM_BUCKET_SEC: f64 = 0.05;
pub const WAVEFORM_VERSION: u8 = 4;
pub const WAVEFORM_FORMAT: &str = "KWAV/4";
const HEADER_BYTES: usize = 40;
const FLAG_PEAKS: u8 = 1;
const FLAG_RMS: u8 = 2;
const FLAG_POS_NEG: u8 = 4;
const DB_FLOOR: f32 = -100.0;
const DB_CEIL: f32 = 0.0;
const MAX_CHANNELS: u8 = 8;

#[derive(Debug, Clone)]
pub struct AudioWaveform {
    pub duration_sec: f64,
    pub sample_rate: u32,
    pub channels: u8,
    pub buckets: u32,
    pub bucket_duration_sec: f64,
    pub bucket_size_samples: u32,
    pub peaks: Vec<Vec<f32>>,
    pub rms: Vec<Vec<f32>>,
    pub pos_peaks: Vec<Vec<f32>>,
    pub neg_peaks: Vec<Vec<f32>>,
}

pub fn encode_audio_waveform(wf: &AudioWaveform) -> Vec<u8> {
    let channels = usize::from(wf.channels);
    let buckets = wf.buckets as usize;
    let signed = wf.pos_peaks.len() == channels && wf.neg_peaks.len() == channels;
    let flags = FLAG_PEAKS | FLAG_RMS | if signed { FLAG_POS_NEG } else { 0 };
    let blocks = [&wf.peaks, &wf.rms, &wf.pos_peaks, &wf.neg_peaks];
    let blocks = &blocks[..if signed { 4 } else { 2 }];
    if blocks.iter().any(|block| {
        block.len() != channels || block.iter().any(|channel| channel.len() != buckets)
    }) {
        return Vec::new();
    }
    let mut data = Vec::with_capacity(HEADER_BYTES + channels * buckets * blocks.len());
    data.extend_from_slice(b"KWAV");
    data.extend([WAVEFORM_VERSION, flags, 8, wf.channels]);
    data.extend(wf.duration_sec.to_le_bytes());
    data.extend(wf.sample_rate.to_le_bytes());
    data.extend(wf.bucket_size_samples.to_le_bytes());
    data.extend(wf.buckets.to_le_bytes());
    data.extend(DB_FLOOR.to_le_bytes());
    data.extend(DB_CEIL.to_le_bytes());
    data.extend(0_u32.to_le_bytes());
    let span = f64::from(DB_CEIL - DB_FLOOR);
    for block in blocks {
        data.extend(
            block
                .iter()
                .flatten()
                .map(|&db| ((f64::from(db) - f64::from(DB_FLOOR)) / span * 255.0).round() as u8),
        );
    }
    data
}

pub fn decode_audio_waveform(data: &[u8]) -> AppResult<AudioWaveform> {
    let (mut header, mut payload) = data
        .split_at_checked(HEADER_BYTES)
        .ok_or_else(|| AppError::bad_request("waveform buffer too small"))?;
    if &header[..4] != b"KWAV" {
        return Err(AppError::bad_request("bad waveform magic"));
    }
    if header[4] != WAVEFORM_VERSION || header[6] != 8 {
        return Err(AppError::bad_request(
            "unsupported waveform version or quantization",
        ));
    }
    let flags = header[5];
    let channels = header[7].max(1);
    header.advance(8);
    let duration_sec = header.get_f64_le();
    let sample_rate = header.get_u32_le();
    let bucket_size_samples = header.get_u32_le();
    let buckets = header.get_u32_le();
    let floor = f64::from(header.get_f32_le());
    let span = f64::from(header.get_f32_le()) - floor;
    let mut read_block = |flag| -> AppResult<Vec<Vec<f32>>> {
        if flags & flag == 0 {
            return Ok(Vec::new());
        }
        let mut block = Vec::with_capacity(usize::from(channels));
        for _ in 0..channels {
            let (samples, rest) = payload
                .split_at_checked(buckets as usize)
                .ok_or_else(|| AppError::bad_request("truncated waveform data"))?;
            payload = rest;
            block.push(
                samples
                    .iter()
                    .map(|&byte| (floor + f64::from(byte) / 255.0 * span) as f32)
                    .collect(),
            );
        }
        Ok(block)
    };
    Ok(AudioWaveform {
        duration_sec,
        sample_rate,
        channels,
        buckets,
        bucket_duration_sec: if sample_rate == 0 {
            0.0
        } else {
            f64::from(bucket_size_samples) / f64::from(sample_rate)
        },
        bucket_size_samples,
        peaks: read_block(FLAG_PEAKS)?,
        rms: read_block(FLAG_RMS)?,
        pos_peaks: read_block(FLAG_POS_NEG)?,
        neg_peaks: read_block(FLAG_POS_NEG)?,
    })
}

fn to_db(linear: f64) -> f32 {
    (20.0 * linear.max(1e-12).log10()).max(f64::from(DB_FLOOR)) as f32
}

pub fn merge_audio_waveform(wf: &AudioWaveform, target_bucket_sec: f64) -> AudioWaveform {
    let base = wf.bucket_duration_sec;
    if base <= 0.0 || !target_bucket_sec.is_finite() || target_bucket_sec <= base {
        return wf.clone();
    }
    let factor = (target_bucket_sec / base).round() as u32;
    if factor <= 1 {
        return wf.clone();
    }
    let merge = |block: &[Vec<f32>], aggregate: fn(&[f32]) -> f32| {
        block
            .iter()
            .map(|channel| channel.chunks(factor as usize).map(aggregate).collect())
            .collect()
    };
    let maximum = |values: &[f32]| values.iter().copied().fold(DB_FLOOR, f32::max);
    let rms = |values: &[f32]| {
        let energy: f64 = values
            .iter()
            .map(|&db| 10_f64.powf(f64::from(db) / 10.0))
            .sum();
        to_db((energy / values.len() as f64).sqrt())
    };
    AudioWaveform {
        duration_sec: wf.duration_sec,
        sample_rate: wf.sample_rate,
        channels: wf.channels,
        buckets: wf.buckets.div_ceil(factor),
        bucket_duration_sec: f64::from(factor) * base,
        bucket_size_samples: wf.bucket_size_samples.saturating_mul(factor),
        peaks: merge(&wf.peaks, maximum),
        rms: merge(&wf.rms, rms),
        pos_peaks: merge(&wf.pos_peaks, maximum),
        neg_peaks: merge(&wf.neg_peaks, maximum),
    }
}

type AudioInfo = (f64, Option<i64>, Option<i64>, Option<i64>);

pub fn probe_local_audio_duration_fast(path: &Path) -> Option<AudioInfo> {
    let file = std::fs::File::open(path).ok()?;
    #[cfg(target_os = "linux")]
    let _cache_guard = {
        use std::os::unix::io::AsRawFd;

        struct FadviseDontNeedGuard<'a>(&'a std::fs::File);

        impl Drop for FadviseDontNeedGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: 借用保证文件描述符在 drop 期间仍有效，调用不接管所有权。
                unsafe {
                    libc::posix_fadvise(self.0.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
                }
            }
        }

        // SAFETY: file 持有已打开的描述符，偏移和长度均为 0 表示整个文件。
        unsafe {
            libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM);
        }
        FadviseDontNeedGuard(&file)
    };

    let mut reader = io::BufReader::with_capacity(16 * 1024, &file);
    let options = ParseOptions::new()
        .read_tags(false)
        .parsing_mode(ParsingMode::Relaxed);
    let tagged_file = path
        .extension()
        .and_then(FileType::from_ext)
        .and_then(|file_type| {
            Probe::with_file_type(&mut reader, file_type)
                .options(options)
                .read()
                .ok()
        })
        .or_else(|| {
            reader.rewind().ok()?;
            Probe::new(reader)
                .guess_file_type()
                .ok()?
                .options(options)
                .read()
                .ok()
        })?;
    let properties = tagged_file.properties();
    let duration = properties.duration().as_secs_f64();
    let bitrate = properties
        .audio_bitrate()
        .or_else(|| properties.overall_bitrate());
    (duration > 0.0).then(|| {
        (
            duration,
            properties.sample_rate().map(i64::from),
            properties.channels().map(i64::from),
            bitrate.map(|kbps| i64::from(kbps) * 1000),
        )
    })
}

fn parse_probe(data: &[u8]) -> AppResult<AudioInfo> {
    let raw: Value = serde_json::from_slice(data)
        .map_err(|error| AppError::internal(format!("ffprobe 解析失败: {error}")))?;
    let stream = &raw["streams"][0];
    let format = &raw["format"];
    let integer = |value: &Value| {
        value
            .as_i64()
            .or_else(|| value.as_str()?.parse().ok())
            .filter(|&number| number > 0)
    };
    let duration = [&format["duration"], &stream["duration"]]
        .into_iter()
        .find_map(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str()?.parse().ok())
                .filter(|&seconds| seconds.is_finite() && seconds > 0.0)
        })
        .unwrap_or_default();
    Ok((
        duration,
        integer(&stream["sample_rate"]),
        integer(&stream["channels"]),
        integer(&stream["bit_rate"]).or_else(|| integer(&format["bit_rate"])),
    ))
}

const LOCAL_PROTOCOL_WHITELIST: &str = "file,pipe";
const REMOTE_PROTOCOL_WHITELIST: &str = "http,https,tls,tcp,httpproxy,crypto,pipe";
const REMOTE_RW_TIMEOUT_US: &str = "30000000";

fn is_remote_http_source(source: &str) -> bool {
    source.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

fn add_protocol_policy(command: &mut Command, source: &str) {
    if is_remote_http_source(source) {
        command.args([
            "-protocol_whitelist",
            REMOTE_PROTOCOL_WHITELIST,
            "-rw_timeout",
            REMOTE_RW_TIMEOUT_US,
        ]);
    } else {
        command.args(["-protocol_whitelist", LOCAL_PROTOCOL_WHITELIST]);
    }
}

fn add_user_agent(command: &mut Command, source: &str) {
    if let Some(agent) = get_source_user_agent(source) {
        command.args(["-user_agent", agent]);
    }
}

fn process_error(
    program: &str,
    status: std::process::ExitStatus,
    stderr: &str,
    source: &str,
) -> AppError {
    let tail = stderr.as_bytes();
    let tail = String::from_utf8_lossy(&tail[tail.len().saturating_sub(8192)..]);
    let message = tail.trim().replace(source, "<input>");
    AppError::internal(format!("{program} ({status}): {message}"))
}

async fn probe_source(source: &str) -> AppResult<AudioInfo> {
    let mut command = Command::new("ffprobe");
    command
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .args(["-v", "error"]);
    add_protocol_policy(&mut command, source);
    add_user_agent(&mut command, source);
    command.args([
        "-select_streams",
        "a:0",
        "-show_entries",
        "stream=sample_rate,channels,bit_rate,duration:format=duration,bit_rate",
        "-of",
        "json",
        "-probesize",
        "131072",
        "-analyzeduration",
        "1000000",
        "-i",
        source,
    ]);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| AppError::internal("ffprobe 探测超时"))??;
    if !output.status.success() {
        return Err(process_error(
            "ffprobe",
            output.status,
            &String::from_utf8_lossy(&output.stderr),
            source,
        ));
    }
    parse_probe(&output.stdout)
}

pub async fn probe_audio_duration_ffprobe(source: &str) -> Option<AudioInfo> {
    probe_source(source).await.ok().filter(|info| info.0 > 0.0)
}

async fn progress_duration(source: &str, hint: Option<f64>) -> Option<f64> {
    if let Some(seconds) = hint.filter(|seconds| seconds.is_finite() && *seconds > 0.0) {
        return Some(seconds);
    }
    probe_audio_duration_ffprobe(source)
        .await
        .map(|info| info.0)
}

fn ffmpeg_input(source: &str, progress: bool) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-nostats"]);
    if progress {
        command.args(["-progress", "pipe:1"]);
    } else {
        command.args(["-loglevel", "error"]);
    }
    add_protocol_policy(&mut command, source);
    if is_remote_http_source(source) {
        command.args([
            "-reconnect",
            "1",
            "-reconnect_on_network_error",
            "1",
            "-reconnect_streamed",
            "1",
            "-reconnect_delay_max",
            "5",
        ]);
    }
    add_user_agent(&mut command, source);
    command.args(["-i", source, "-vn"]);
    command
}

async fn read_stderr(mut reader: impl AsyncRead + Unpin) -> io::Result<String> {
    const KEEP: usize = 64 * 1024;
    let mut tail = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let size = reader.read(&mut chunk).await?;
        if size == 0 {
            return Ok(String::from_utf8_lossy(&tail).into_owned());
        }
        tail.extend_from_slice(&chunk[..size]);
        if tail.len() > KEEP * 2 {
            tail.drain(..tail.len() - KEEP);
        }
    }
}

async fn run_ffmpeg<Output, Reader>(
    mut command: Command,
    source: &str,
    read_stdout: impl FnOnce(ChildStdout) -> Reader,
) -> AppResult<(Output, String)>
where
    Reader: Future<Output = io::Result<Output>>,
{
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("ffmpeg stdout 不可用"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AppError::internal("ffmpeg stderr 不可用"))?;
    let (output, errors, status) =
        tokio::try_join!(read_stdout(stdout), read_stderr(stderr), child.wait())?;
    if !status.success() {
        return Err(process_error("ffmpeg", status, &errors, source));
    }
    Ok((output, errors))
}

fn timemark_seconds(timemark: &str) -> Option<f64> {
    let mut parts = timemark.split(':');
    let hours = parts.next()?.parse::<u64>().ok()?;
    let minutes = parts.next()?.parse::<u64>().ok()?;
    let seconds = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() || !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds)
}

async fn read_progress(
    reader: impl AsyncRead + Unpin,
    duration: Option<f64>,
    on_progress: impl Fn(u8, &str),
) -> io::Result<()> {
    let mut lines = BufReader::new(reader).lines();
    while let Some(line) = lines.next_line().await? {
        let Some(timemark) = line.strip_prefix("out_time=") else {
            continue;
        };
        let Some(seconds) = timemark_seconds(timemark) else {
            continue;
        };
        let percent = duration.map_or(0, |total| (seconds / total * 100.0).min(100.0) as u8);
        on_progress(percent, timemark);
    }
    Ok(())
}

pub async fn convert_audio_to_m4a<F>(
    source: &str,
    output_path: &Path,
    bit_rate: u32,
    duration_hint: Option<f64>,
    on_progress: F,
) -> AppResult<()>
where
    F: Fn(u8, Option<String>) + Send + Sync + 'static,
{
    let duration = progress_duration(source, duration_hint).await;
    let mut command = ffmpeg_input(source, true);
    command
        .args([
            "-c:a",
            "aac",
            "-b:a",
            &format!("{bit_rate}k"),
            "-f",
            "ipod",
            "-movflags",
            "frag_keyframe+empty_moov",
            "-y",
        ])
        .arg(output_path);
    run_ffmpeg(command, source, |stdout| {
        read_progress(stdout, duration, |percent, time| {
            on_progress(percent, Some(time.to_owned()))
        })
    })
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoudnormResult {
    pub input_i: String,
    pub input_tp: String,
    pub input_lra: String,
    pub input_thresh: String,
    pub output_i: String,
    pub output_tp: String,
    pub output_lra: String,
    pub output_thresh: String,
    pub normalization_type: String,
    pub target_offset: String,
}

fn format_measurement(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.2}")
    } else {
        String::new()
    }
}

pub fn empty_loudnorm_with_i(lufs: f64) -> LoudnormResult {
    LoudnormResult {
        input_i: format_measurement(lufs),
        ..Default::default()
    }
}

pub fn parse_ebur128_summary(stderr: &str) -> AppResult<LoudnormResult> {
    let mut integrated = None;
    let mut threshold = None;
    let mut range = None;
    let mut sample_peak = None;
    let mut true_peak = None;
    let mut section = "";
    for line in stderr.lines().map(str::trim) {
        if matches!(line, "Sample peak:" | "True peak:") {
            section = line;
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        let Some(label) = fields.next() else { continue };
        let Some(value) = fields.next().and_then(|field| field.parse::<f64>().ok()) else {
            continue;
        };
        match (label, fields.next()) {
            ("I:", Some("LUFS")) if integrated.is_none() && value.is_finite() => {
                integrated = Some(value)
            }
            ("Threshold:", Some("LUFS")) if threshold.is_none() && value.is_finite() => {
                threshold = Some(value)
            }
            ("LRA:", Some("LU")) if range.is_none() && value.is_finite() => range = Some(value),
            ("Peak:", Some("dBFS")) if section == "Sample peak:" => sample_peak = Some(value),
            ("Peak:", Some("dBFS")) if section == "True peak:" => true_peak = Some(value),
            _ => (),
        }
    }
    let integrated = integrated
        .ok_or_else(|| AppError::internal("ebur128 输出里找不到 Integrated loudness (I:)"))?;
    Ok(LoudnormResult {
        input_tp: true_peak
            .or(sample_peak)
            .map(format_measurement)
            .unwrap_or_default(),
        input_lra: range.map(format_measurement).unwrap_or_default(),
        input_thresh: threshold.map(format_measurement).unwrap_or_default(),
        ..empty_loudnorm_with_i(integrated)
    })
}

fn unsupported_true_peak(error: &AppError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    [
        "reinitializing filters",
        "inject frame into filter network",
        "failed to configure output pad",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

pub async fn calculate_lufs_read_only<F>(
    source: &str,
    duration_hint: Option<f64>,
    on_progress: F,
) -> AppResult<LoudnormResult>
where
    F: Fn(u8) + Send + Sync + 'static,
{
    let duration = progress_duration(source, duration_hint).await;
    let measure = async |mode: &str| {
        let mut command = ffmpeg_input(source, true);
        command.args(["-af", &format!("ebur128=peak={mode}"), "-f", "null", "-"]);
        let (_, stderr) = run_ffmpeg(command, source, |stdout| {
            read_progress(stdout, duration, |percent, _| {
                if duration.is_some() {
                    on_progress(percent.min(99));
                }
            })
        })
        .await?;
        parse_ebur128_summary(&stderr)
    };
    match measure("sample+true").await {
        Err(error) if unsupported_true_peak(&error) => measure("sample").await,
        result => result,
    }
}

#[derive(Clone, Default)]
struct ChannelLevels {
    positive: f64,
    negative: f64,
    sum_squares: f64,
}

impl AudioWaveform {
    fn flush_bucket(&mut self, levels: &mut [ChannelLevels], frames: u32) {
        for (channel, level) in levels.iter_mut().enumerate() {
            let positive = to_db(level.positive);
            let negative = to_db(level.negative);
            self.peaks[channel].push(positive.max(negative));
            self.rms[channel].push(to_db((level.sum_squares / f64::from(frames)).sqrt()));
            self.pos_peaks[channel].push(positive);
            self.neg_peaks[channel].push(negative);
            *level = ChannelLevels::default();
        }
        self.buckets += 1;
    }
}

async fn read_pcm(
    mut reader: impl AsyncRead + Unpin,
    sample_rate: u32,
    channels: u8,
    duration_hint: f64,
    on_progress: impl Fn(u8),
) -> io::Result<AudioWaveform> {
    let rate = f64::from(sample_rate);
    let bucket_size_samples = (rate * DEFAULT_WAVEFORM_BUCKET_SEC).round().max(1.0) as u32;
    let channel_count = usize::from(channels);
    let mut waveform = AudioWaveform {
        duration_sec: 0.0,
        sample_rate,
        channels,
        buckets: 0,
        bucket_duration_sec: f64::from(bucket_size_samples) / rate,
        bucket_size_samples,
        peaks: vec![Vec::new(); channel_count],
        rms: vec![Vec::new(); channel_count],
        pos_peaks: vec![Vec::new(); channel_count],
        neg_peaks: vec![Vec::new(); channel_count],
    };
    let mut levels = vec![ChannelLevels::default(); channel_count];
    let mut bucket_frames = 0;
    let mut total_frames = 0_u64;
    let expected_frames = (duration_hint * rate).round();
    let mut last_report: Option<Instant> = None;
    let frame_bytes = channel_count * 2;
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut pending = 0;
    loop {
        let read = reader.read(&mut buffer[pending..]).await?;
        if read == 0 {
            break;
        }
        let count = pending + read;
        let frames = buffer[..count].chunks_exact(frame_bytes);
        pending = frames.remainder().len();
        total_frames += frames.len() as u64;
        for frame in frames {
            for (level, &bytes) in levels.iter_mut().zip(frame.as_chunks::<2>().0) {
                let sample = f64::from(i16::from_le_bytes(bytes)) / 32768.0;
                level.positive = level.positive.max(sample);
                level.negative = level.negative.max(-sample);
                level.sum_squares += sample * sample;
            }
            bucket_frames += 1;
            if bucket_frames == bucket_size_samples {
                waveform.flush_bucket(&mut levels, bucket_frames);
                bucket_frames = 0;
            }
        }
        buffer.copy_within(count - pending..count, 0);
        if expected_frames > 0.0
            && last_report.is_none_or(|last| last.elapsed() >= Duration::from_millis(250))
        {
            on_progress((total_frames as f64 / expected_frames * 100.0).min(99.0) as u8);
            last_report = Some(Instant::now());
        }
    }
    if bucket_frames > 0 {
        waveform.flush_bucket(&mut levels, bucket_frames);
    }
    waveform.duration_sec = total_frames as f64 / rate;
    Ok(waveform)
}

pub async fn compute_audio_waveform<F>(source: &str, on_progress: F) -> AppResult<AudioWaveform>
where
    F: Fn(u8) + Send + Sync + 'static,
{
    let (duration, rate, channels, _) = probe_source(source).await?;
    let sample_rate = rate
        .and_then(|rate| u32::try_from(rate).ok())
        .ok_or_else(|| AppError::internal("ffprobe 未返回有效采样率"))?;
    let channels = channels
        .ok_or_else(|| AppError::internal("ffprobe 未返回有效声道数"))?
        .min(i64::from(MAX_CHANNELS)) as u8;
    let mut command = ffmpeg_input(source, false);
    command.args([
        "-ac",
        &channels.to_string(),
        "-ar",
        &sample_rate.to_string(),
        "-f",
        "s16le",
        "-",
    ]);
    let (waveform, _) = run_ffmpeg(command, source, |stdout| {
        read_pcm(stdout, sample_rate, channels, duration, on_progress)
    })
    .await?;
    if waveform.buckets == 0 {
        return Err(AppError::internal("ffmpeg 没有解码出任何音频样本"));
    }
    Ok(waveform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    fn sample_waveform() -> AudioWaveform {
        AudioWaveform {
            duration_sec: 0.15,
            sample_rate: 44100,
            channels: 2,
            buckets: 3,
            bucket_duration_sec: DEFAULT_WAVEFORM_BUCKET_SEC,
            bucket_size_samples: 2205,
            peaks: vec![vec![-3.0, -10.0, -30.0], vec![-6.0, -20.0, -40.0]],
            rms: vec![vec![-6.0, -15.0, -35.0], vec![-9.0, -25.0, -45.0]],
            pos_peaks: vec![vec![-3.0, -12.0, -30.0], vec![-5.0, -18.0, -40.0]],
            neg_peaks: vec![vec![-4.0, -14.0, -32.0], vec![-7.0, -22.0, -42.0]],
        }
    }

    #[test]
    fn kwav_v4_matches_node_bytes_and_round_trips_all_channels() {
        let original = sample_waveform();
        let encoded = encode_audio_waveform(&original);
        assert_eq!(
            hex::encode(&encoded),
            concat!(
                "4b57415604070802333333333333c33f44ac00009d080000030000000000c8c20000000000000000",
                "f7e6b3f0cc99f0d9a6e8bf8cf7e0b3f2d199f5dbadedc794"
            )
        );
        let decoded = decode_audio_waveform(&encoded).unwrap();
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.duration_sec, original.duration_sec);
        assert_eq!(decoded.bucket_duration_sec, 0.05);
        assert_eq!(decoded.sample_rate, 44100);
        for (expected, actual) in [
            (original.peaks, &decoded.peaks),
            (original.rms, &decoded.rms),
            (original.pos_peaks, &decoded.pos_peaks),
            (original.neg_peaks, &decoded.neg_peaks),
        ] {
            for (left, right) in expected.iter().flatten().zip(actual.iter().flatten()) {
                assert!((left - right).abs() < 0.2);
            }
        }
        assert_eq!(encode_audio_waveform(&decoded), encoded);
    }

    #[test]
    fn kwav_handles_optional_envelopes_custom_db_range_and_clipping() {
        let mut wf = sample_waveform();
        wf.pos_peaks.clear();
        wf.neg_peaks.clear();
        wf.peaks[0] = vec![-150.0, -50.0, 4.0];
        let encoded = encode_audio_waveform(&wf);
        assert_eq!(encoded[5], 3);
        assert_eq!(encoded.len(), HEADER_BYTES + 12);
        assert_eq!(&encoded[40..43], &[0, 128, 255]);
        let decoded = decode_audio_waveform(&encoded).unwrap();
        assert!(decoded.pos_peaks.is_empty() && decoded.neg_peaks.is_empty());
        let custom = hex::decode(concat!(
            "4b57415604070802333333333333c33f44ac00009d08000003000000000048c20000204100000000",
            "c8aa55bb802bbb9540ae6a15c8a255bf882bc4994db77722"
        ))
        .unwrap();
        assert_eq!(decode_audio_waveform(&custom).unwrap().peaks[0][1], -10.0);
    }

    #[test]
    fn kwav_rejects_bad_headers_and_truncated_blocks() {
        let encoded = encode_audio_waveform(&sample_waveform());
        for length in 0..encoded.len() {
            assert!(decode_audio_waveform(&encoded[..length]).is_err());
        }
        for offset in [0, 4, 6] {
            let mut corrupt = encoded.clone();
            corrupt[offset] = 0xff;
            assert!(decode_audio_waveform(&corrupt).is_err());
        }
        let mut huge = encoded;
        huge[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_audio_waveform(&huge).is_err());
    }

    #[test]
    fn merge_rounds_to_whole_buckets_and_averages_linear_energy() {
        let mut wf = sample_waveform();
        wf.rms[0] = vec![0.0, -100.0, -35.0];
        assert_eq!(merge_audio_waveform(&wf, 0.01).buckets, 3);
        assert_eq!(merge_audio_waveform(&wf, 0.071).buckets, 3);
        let merged = merge_audio_waveform(&wf, 0.11);
        assert_eq!(merged.buckets, 2);
        assert_eq!(merged.bucket_size_samples, 4410);
        assert_eq!(merged.bucket_duration_sec, 0.1);
        assert_eq!(merged.duration_sec, wf.duration_sec);
        assert_eq!(merged.peaks[0], [-3.0, -30.0]);
        assert_eq!(merged.pos_peaks[1], [-5.0, -40.0]);
        assert_eq!(merged.neg_peaks[0], [-4.0, -32.0]);
        assert!((merged.rms[0][0] + 3.0103).abs() < 0.0001);
        assert_eq!(merged.rms[0][1], -35.0);
    }

    #[test]
    fn ebur128_uses_integrated_threshold_and_prefers_true_peak() {
        let summary = "[Parsed_ebur128_0] t: 0.19 I: -70.0 LUFS\n\
            Integrated loudness:\n  I: -14.2 LUFS\n  Threshold: -24.5 LUFS\n\
            Loudness range:\n  LRA: 6.3 LU\n  Threshold: -33.4 LUFS\n\
            Sample peak:\n  Peak: -12.3 dBFS\nTrue peak:\n  Peak: -10.1 dBFS\n";
        let result = parse_ebur128_summary(summary).unwrap();
        assert_eq!(result.input_i, "-14.20");
        assert_eq!(result.input_tp, "-10.10");
        assert_eq!(result.input_lra, "6.30");
        assert_eq!(result.input_thresh, "-24.50");
        assert!(result.output_i.is_empty() && result.normalization_type.is_empty());
        let sample =
            parse_ebur128_summary("Sample peak:\nPeak: -20.5 dBFS\nI: -9.90 LUFS").unwrap();
        assert_eq!(sample.input_tp, "-20.50");
        assert!(sample.input_thresh.is_empty() && sample.input_lra.is_empty());
        let silent = parse_ebur128_summary("I: -70.0 LUFS\nTrue peak:\nPeak: -inf dBFS").unwrap();
        assert!(silent.input_tp.is_empty());
        assert!(parse_ebur128_summary("t: 0.5 I: -70 LUFS").is_err());
        assert!(parse_ebur128_summary("I: nan LUFS").is_err());
        assert!(unsupported_true_peak(&AppError::internal(
            "Error reinitializing filters!"
        )));
        assert!(!unsupported_true_peak(&AppError::internal(
            "file not found"
        )));
    }

    fn mono_wav() -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend(16036_u32.to_le_bytes());
        bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(16000_u32.to_le_bytes());
        bytes.extend(b"\x02\0\x10\0data");
        bytes.extend(16000_u32.to_le_bytes());
        bytes.resize(16044, 0);
        bytes
    }

    #[test]
    fn local_probe_recognizes_wav_with_wrong_or_unknown_extension() {
        let root = tempfile::tempdir().unwrap();
        for name in ["mono.mp3", "mono.unknown"] {
            let path = root.path().join(name);
            std::fs::write(&path, mono_wav()).unwrap();
            assert_eq!(
                probe_local_audio_duration_fast(&path),
                Some((1.0, Some(8000), Some(1), Some(128000))),
                "{name}"
            );
        }
    }

    #[test]
    fn both_probe_paths_report_seconds_hertz_channels_and_bits_per_second() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mono.wav");
        std::fs::write(&path, mono_wav()).unwrap();
        let expected = (1.0, Some(8000), Some(1), Some(128000));
        assert_eq!(probe_local_audio_duration_fast(&path), Some(expected));
        let raw = br#"{"streams":[{"sample_rate":"8000","channels":1,"bit_rate":"128000"}],"format":{"duration":"1.000"}}"#;
        assert_eq!(parse_probe(raw).unwrap(), expected);
        assert_eq!(
            parse_probe(br#"{"streams":[{"duration":2.5}],"format":{"bit_rate":"192000"}}"#)
                .unwrap(),
            (2.5, None, None, Some(192000))
        );
        assert!(parse_probe(b"garbage").is_err());
    }

    #[test]
    fn remote_options_precede_input_and_local_paths_get_no_http_flags() {
        let command = ffmpeg_input("HTTPS://d.pcs.baidu.com/file", false);
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        let input = args.iter().position(|&arg| arg == "-i").unwrap();
        let options = &args[..input];
        assert!(options
            .windows(2)
            .any(|pair| pair == ["-protocol_whitelist", REMOTE_PROTOCOL_WHITELIST]));
        assert!(options
            .windows(2)
            .any(|pair| pair == ["-rw_timeout", REMOTE_RW_TIMEOUT_US]));
        assert!(options
            .windows(2)
            .any(|pair| pair == ["-user_agent", "pan.baidu.com"]));
        assert!(options
            .windows(2)
            .any(|pair| pair == ["-reconnect_on_network_error", "1"]));

        let local = ffmpeg_input("/tmp/local.wav", true);
        let local_args: Vec<_> = local
            .as_std()
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        let local_input = local_args.iter().position(|&arg| arg == "-i").unwrap();
        let local_options = &local_args[..local_input];
        assert!(local_options
            .windows(2)
            .any(|pair| pair == ["-protocol_whitelist", LOCAL_PROTOCOL_WHITELIST]));
        assert!(local_options
            .iter()
            .all(|&arg| arg != "-user_agent" && arg != "-reconnect" && arg != "-rw_timeout"));
    }

    #[tokio::test]
    async fn streaming_pcm_preserves_partial_frames_channels_and_final_bucket() {
        let (reader, mut writer) = tokio::io::duplex(3);
        let pcm: Vec<_> = [16384_i16, 0, -32768, 0, 0, -16384]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let send = async move {
            writer.write_all(&pcm).await.unwrap();
            writer.shutdown().await.unwrap();
        };
        let (waveform, ()) = tokio::join!(
            read_pcm(reader, 40, 2, 0.0, |_| panic!("unknown duration")),
            send
        );
        let waveform = waveform.unwrap();
        assert_eq!(waveform.buckets, 2);
        assert_eq!(waveform.duration_sec, 0.075);
        assert_eq!(waveform.bucket_size_samples, 2);
        assert_eq!(waveform.peaks[0], [0.0, DB_FLOOR]);
        assert_eq!(waveform.neg_peaks[0], [0.0, DB_FLOOR]);
        assert_eq!(waveform.pos_peaks[1], [DB_FLOOR, DB_FLOOR]);
        assert!((waveform.pos_peaks[0][0] + 6.0206).abs() < 0.001);
        assert!((waveform.rms[0][0] + 2.0412).abs() < 0.001);
        assert!((waveform.neg_peaks[1][1] + 6.0206).abs() < 0.001);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn drains_progress_and_summary_from_separate_pipes_and_propagates_failure() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf 'out_time=N/A\nout_time=00:00:05.500000\nout_time=00:00:20.00\n'; printf 'I: -12.0 LUFS\n' >&2"]);
        let progress = std::cell::RefCell::new(Vec::new());
        let (_, summary) = run_ffmpeg(command, "source", |stdout| {
            read_progress(stdout, Some(10.0), |percent, _| {
                progress.borrow_mut().push(percent)
            })
        })
        .await
        .unwrap();
        assert_eq!(progress.into_inner(), [55, 100]);
        assert_eq!(parse_ebur128_summary(&summary).unwrap().input_i, "-12.00");
        let mut failure = Command::new("sh");
        failure.args(["-c", "printf 'Cannot open secret-url' >&2; exit 1"]);
        let error = run_ffmpeg(failure, "secret-url", |stdout| {
            read_progress(stdout, None, |_, _| {})
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Cannot open <input>"));
    }
}
