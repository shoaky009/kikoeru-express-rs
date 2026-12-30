use chardetng::EncodingDetector;
use encoding_rs::{Encoding, UTF_8};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time: i64,
    #[serde(rename = "timeEnd", skip_serializing_if = "Option::is_none")]
    pub time_end: Option<i64>,
    pub text: String,
    #[serde(rename = "extLrc", default)]
    pub ext_lrc: Vec<serde_json::Value>,
}

pub fn detect_and_decode_text(bytes: &[u8]) -> (String, String) {
    let encoding = if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        encoding
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_owned(), UTF_8.name().to_owned());
    } else {
        let mut detector = EncodingDetector::new();
        detector.feed(bytes, true);
        detector.guess(None, false)
    };
    let (text, _) = encoding.decode_with_bom_removal(bytes);
    (text.into_owned(), encoding.name().to_owned())
}

fn timestamp(time: &str, fraction_unit_ms: i64) -> Option<i64> {
    let (whole, fraction) = time.split_once(['.', ','])?;
    let mut parts = whole.rsplit(':');
    let seconds = parts.next()?.parse::<i64>().ok()?;
    let minutes = parts.next()?.parse::<i64>().ok()?;
    let hours = parts.next().unwrap_or("0").parse::<i64>().ok()?;
    let millis = fraction
        .parse::<i64>()
        .ok()?
        .checked_mul(fraction_unit_ms)?;
    hours
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)
}

pub fn parse_lrc(text: &str, remove_blank: bool) -> Vec<LyricLine> {
    static TIME: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"^\[((?:[0-9]+:)?[0-9]+:[0-9]+\.[0-9]+)\](.*)$"));
    let Ok(pattern) = TIME.as_ref() else {
        return Vec::new();
    };
    let mut lines: Vec<_> = text
        .trim_start_matches('\u{feff}')
        .split(['\r', '\n'])
        .filter_map(|line| {
            let (_, [start, lyric]) = pattern.captures(line.trim())?.extract();
            let lyric = lyric.trim();
            if remove_blank && lyric.is_empty() {
                return None;
            }
            Some(LyricLine {
                time: timestamp(start, 10)?,
                time_end: None,
                text: lyric.to_owned(),
                ext_lrc: Vec::new(),
            })
        })
        .collect();
    lines.sort_by_key(|line| line.time);
    lines
}

pub fn parse_srt_or_vtt(text: &str) -> Vec<LyricLine> {
    static TIMING: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"((?:[0-9]+:)?[0-9]+:[0-9]+[.,][0-9]+)\s*-->\s*",
            r"((?:[0-9]+:)?[0-9]+:[0-9]+[.,][0-9]+)"
        ))
    });
    let Ok(pattern) = TIMING.as_ref() else {
        return Vec::new();
    };
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .peekable();
    lines.next_if_eq(&"WEBVTT");
    let mut cues = Vec::new();
    while let Some(first) = lines.next() {
        if first.is_empty() {
            continue;
        }
        let mut chunk = lines.by_ref().take_while(|line| !line.is_empty());
        let timing = if first.bytes().all(|byte| byte.is_ascii_digit()) {
            chunk.next().unwrap_or_default()
        } else {
            first
        };
        let Some(times) = pattern.captures(timing) else {
            chunk.for_each(drop);
            continue;
        };
        let (_, [start, end]) = times.extract();
        let text = chunk.collect::<Vec<_>>().join("\n");
        if let (Some(time), Some(time_end)) = (timestamp(start, 1), timestamp(end, 1)) {
            cues.push(LyricLine {
                time,
                time_end: Some(time_end),
                text,
                ext_lrc: Vec::new(),
            });
        }
    }
    cues
}

fn format_timestamp(millis: i64) -> String {
    let hours = millis / 3_600_000;
    let minutes = millis / 60_000 % 60;
    let seconds = millis / 1000 % 60;
    let fraction = millis % 1000;
    let short = format!("{minutes:02}:{seconds:02}.{fraction:03}");
    if hours == 0 {
        short
    } else {
        format!("{hours}:{short}")
    }
}

pub fn format_vtt(lines: &[LyricLine]) -> String {
    let mut output = String::from("WEBVTT\n\n");
    for (index, line) in lines.iter().enumerate() {
        let end = line.time_end.filter(|&end| end >= 0).unwrap_or_else(|| {
            lines.get(index + 1).map_or_else(
                || line.time.saturating_add(60 * 1000 * 3600 * 3600),
                |next| next.time.saturating_sub(1),
            )
        });
        output.push_str(&format_timestamp(line.time));
        output.push_str(" --> ");
        output.push_str(&format_timestamp(end));
        output.push('\n');
        output.push_str(&line.text);
        output.push_str("\n\n");
    }
    output
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<_> = right.to_lowercase().encode_utf16().collect();
    let mut costs: Vec<usize> = (0..=right.len()).collect();
    for (row, current) in left.to_lowercase().encode_utf16().enumerate() {
        let mut diagonal = costs[0];
        costs[0] = row + 1;
        for (col, &other) in right.iter().enumerate() {
            let previous = costs[col + 1];
            costs[col + 1] = if current == other {
                diagonal
            } else {
                1 + diagonal.min(previous).min(costs[col])
            };
            diagonal = previous;
        }
    }
    costs[right.len()]
}

fn bidirectional_similarity(longer: &[u16], shorter: &[u16]) -> f64 {
    let mut matched = vec![false; longer.len() + 1];
    for index in 0..shorter.len() {
        if longer[index] == shorter[index] {
            matched[index] = true;
        }
        if longer[longer.len() - 1 - index] == shorter[shorter.len() - 1 - index] {
            matched[longer.len() - index] = true;
        }
    }
    matched.into_iter().filter(|&hit| hit).count() as f64 / shorter.len() as f64
}

pub fn audio_lyric_match_level(audio_name: &str, lyric_name: &str) -> f64 {
    if audio_name == lyric_name {
        return 0.0;
    }
    if audio_name.contains(lyric_name) {
        return 1.0;
    }
    let neutral = |name: &str| {
        name.replace("あり", "<o><p><o>")
            .replace("なし", "<o><p><o>")
    };
    if neutral(audio_name) == neutral(lyric_name) {
        return 1.0;
    }
    let not_digit = |byte: &u8| !byte.is_ascii_digit();
    if audio_name.bytes().any(|byte| byte.is_ascii_digit())
        && lyric_name.bytes().any(|byte| byte.is_ascii_digit())
        && audio_name
            .bytes()
            .filter(not_digit)
            .eq(lyric_name.bytes().filter(not_digit))
    {
        return -1.0;
    }

    let audio: Vec<_> = audio_name.encode_utf16().collect();
    let lyric: Vec<_> = lyric_name.encode_utf16().collect();
    let (longer, shorter) = if audio.len() >= lyric.len() {
        (&audio, &lyric)
    } else {
        (&lyric, &audio)
    };
    let distance = edit_distance(audio_name, lyric_name);
    if longer.len() == shorter.len() && distance <= 2 {
        return -1.0;
    }
    let length = longer.len() as f64;
    if (length - distance as f64) / length > 0.8 {
        2.0
    } else if bidirectional_similarity(longer, shorter) > 0.9 {
        3.0
    } else {
        -1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_unicode_boms_and_legacy_japanese() {
        assert_eq!(
            detect_and_decode_text(b"\xef\xbb\xbfabc"),
            ("abc".into(), "UTF-8".into())
        );
        assert_eq!(
            detect_and_decode_text(b"\xff\xfeA\0"),
            ("A".into(), "UTF-16LE".into())
        );
        let text = "[00:00.50]これは日本語の歌詞です。こんにちは、世界！";
        let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(text);
        assert_eq!(detect_and_decode_text(&bytes).0, text);
    }

    #[test]
    fn lrc_sorts_and_preserves_the_hundredths_rule_and_json_shape() {
        let input = "[ar:test]\r[01:02:03.04] last\r\n[00:00.5] A \n[00:00.123]B\n[00:00.09]";
        let lines = parse_lrc(input, true);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            serde_json::to_value(&lines[0]).unwrap(),
            json!({"time":50,"text":"A","extLrc":[]})
        );
        assert_eq!(lines[1].time, 1230);
        assert_eq!(lines[2].time, 3_723_040);
        assert_eq!(parse_lrc(input, false)[1].text, "");
        assert!(parse_lrc("[999999999999999999:01.00]x", true).is_empty());
    }

    #[test]
    fn srt_and_vtt_support_hours_settings_and_multiline_text() {
        let input = "1\r\n00:00:01,500 --> 00:00:03,000\r\n Hello \r\nWorld\r\n\r\nbad\n\n2\n01:01:02.001 --> 01:01:04.010 align:center\nSecond";
        let lines = parse_srt_or_vtt(input);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello\nWorld");
        assert_eq!(lines[0].time_end, Some(3000));
        let vtt = format_vtt(&lines);
        assert_eq!(vtt, "WEBVTT\n\n00:01.500 --> 00:03.000\nHello\nWorld\n\n1:01:02.001 --> 1:01:04.010\nSecond\n\n");
        assert_eq!(parse_srt_or_vtt(&vtt)[1].time, 3_662_001);
    }

    #[test]
    fn vtt_infers_missing_end_times() {
        let lines = parse_lrc("[00:00.50]A\n[00:01.00]B", true);
        assert_eq!(
            format_vtt(&lines),
            "WEBVTT\n\n00:00.500 --> 00:00.999\nA\n\n00:01.000 --> 216000:00:01.000\nB\n\n"
        );
    }

    #[test]
    fn filename_matching_prioritizes_variants_and_rejects_different_tracks() {
        for (audio, lyric, expected) in [
            ("same", "same", 0.0),
            ("a_se", "a", 1.0),
            ("aあり", "aなし", 1.0),
            ("track 10", "track 1", 1.0),
            ("track 1", "track 02", -1.0),
            ("abcde", "abxde", -1.0),
            ("1a", "a1", -1.0),
            ("abcde", "abcdef", 2.0),
            ("abcdefghij", "abcdefghijXXXX", 3.0),
            ("abcde", "xyz", -1.0),
            ("🎧音声", "🎧音声!", 3.0),
            ("🎧音声a", "🎧音声a!", 2.0),
        ] {
            assert_eq!(
                audio_lyric_match_level(audio, lyric),
                expected,
                "{audio} {lyric}"
            );
        }
    }
}
