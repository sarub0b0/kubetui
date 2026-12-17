use std::borrow::Cow;

/// ANSI エスケープシーケンスと不可視の制御文字を取り除いた文字列を返す。
///
/// ログのフィルタリングなど、見た目の文字列に対してマッチさせたい用途に使う。
/// 表示用の文字列（色などの装飾を保持したもの）は別途保持する前提で、
/// この関数はマッチング用途のプレーンな文字列だけを返す。
///
/// 取り除く対象:
/// - CSI シーケンス (`ESC [` ... final byte) — 色・カーソル移動など
/// - OSC シーケンス (`ESC ]` ... `BEL` または `ST`) — タイトル・ハイパーリンクなど
/// - DCS/SOS/PM/APC シーケンス (`ESC P/X/^/_` ... `ST`)
/// - `ESC` に続く 1〜2 文字のエスケープシーケンス (`ESC c`, `ESC ( 0` など)
/// - C0 制御文字 (ただし `\t` と `\n` は空白として見えるため残す)
/// - DEL (`0x7f`) と C1 制御文字 (U+0080..=U+009F)
///
/// 取り除くものがない場合は `Cow::Borrowed` を返し、アロケーションしない。
pub fn strip(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();

    let mut first = 0;
    while first < bytes.len() {
        let b = bytes[first];
        if is_strip_target_start(b) || is_c1_control(bytes, first) {
            break;
        }
        first += 1;
    }

    if first == bytes.len() {
        return Cow::Borrowed(text);
    }

    Cow::Owned(strip_owned(text, first))
}

/// UTF-8 における C1 制御文字 (U+0080..=U+009F、0xc2 0x80..=0x9f) のとき true
fn is_c1_control(bytes: &[u8], i: usize) -> bool {
    bytes[i] == 0xc2 && i + 1 < bytes.len() && (0x80..=0x9f).contains(&bytes[i + 1])
}

/// `\t` と `\n` 以外の C0 制御文字、DEL、ESC のとき true
const fn is_strip_target_start(b: u8) -> bool {
    (b < 0x20 && b != b'\t' && b != b'\n') || b == 0x7f || b == 0x1b
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// 通常の文字列。見つかった文字はそのまま残す
    Normal,
    /// ESC を受信した直後。シーケンスの種別を判定する
    Escape,
    /// CSI シーケンス内。final byte (0x40..=0x7e) まで読み捨てる
    Csi,
    /// OSC シーケンス内。BEL または ST まで読み捨てる
    Osc,
    /// OSC 内で ESC を受信した直後。ST (ESC \) かどうかを判定する
    OscEscape,
    /// DCS/SOS/PM/APC シーケンス内。ST まで読み捨てる
    String,
    /// 文字列シーケンス内で ESC を受信した直後。ST かどうかを判定する
    StringEscape,
}

/// `first` より前に取り除く対象がないことがわかっている入力に対して、
/// エスケープシーケンスと制御文字を取り除いた文字列を組み立てる。
fn strip_owned(text: &str, first: usize) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();

    let mut out = String::with_capacity(len);
    out.push_str(&text[..first]);

    let mut state = State::Normal;
    let mut run_start = first;
    let mut i = first;

    while i < len {
        let b = bytes[i];

        match state {
            State::Normal => {
                if b == 0x1b {
                    out.push_str(&text[run_start..i]);
                    state = State::Escape;
                    i += 1;
                } else if is_strip_target_start(b) {
                    out.push_str(&text[run_start..i]);
                    i += 1;
                    run_start = i;
                } else if is_c1_control(bytes, i) {
                    // UTF-8 における C1 制御文字 (U+0080..=U+009F)
                    out.push_str(&text[run_start..i]);
                    i += 2;
                    run_start = i;
                } else {
                    i += 1;
                }
            }

            State::Escape => {
                match b {
                    b'[' => {
                        state = State::Csi;
                        i += 1;
                    }
                    b']' => {
                        state = State::Osc;
                        i += 1;
                    }
                    b'P' | b'X' | b'^' | b'_' => {
                        state = State::String;
                        i += 1;
                    }
                    0x20..=0x2f => {
                        // intermediate bytes (nF シーケンス: ESC ( 0 など)
                        i += 1;
                    }
                    0x30..=0x7e => {
                        // final byte。1〜2 文字のエスケープシーケンスはここで終わる
                        state = State::Normal;
                        i += 1;
                        run_start = i;
                    }
                    _ => {
                        // 不正なシーケンス。ESC だけを捨ててこのバイトから通常文字として扱う
                        state = State::Normal;
                        run_start = i;
                    }
                }
            }

            State::Csi => {
                match b {
                    0x40..=0x7e => {
                        // final byte でシーケンス終了
                        state = State::Normal;
                        i += 1;
                        run_start = i;
                    }
                    0x20..=0x3f => {
                        // parameter bytes (0x30..=0x3f) / intermediate bytes (0x20..=0x2f)
                        i += 1;
                    }
                    _ => {
                        // 不正なシーケンス。このバイトから通常文字として扱う
                        state = State::Normal;
                        run_start = i;
                    }
                }
            }

            State::Osc => {
                match b {
                    0x07 => {
                        // BEL でシーケンス終了
                        state = State::Normal;
                        i += 1;
                        run_start = i;
                    }
                    0x1b => {
                        state = State::OscEscape;
                        i += 1;
                    }
                    _ => {
                        i += 1;
                    }
                }
            }

            State::OscEscape => {
                if b == b'\\' {
                    // ST (ESC \) でシーケンス終了
                    state = State::Normal;
                    i += 1;
                    run_start = i;
                } else {
                    // ST でなければ、ESC が新しいシーケンスを始める。
                    // このバイトは ESC 直後のバイトとして再判定する
                    state = State::Escape;
                }
            }

            State::String => {
                match b {
                    0x1b => {
                        state = State::StringEscape;
                        i += 1;
                    }
                    _ => {
                        i += 1;
                    }
                }
            }

            State::StringEscape => {
                if b == b'\\' {
                    state = State::Normal;
                    i += 1;
                    run_start = i;
                } else {
                    state = State::Escape;
                }
            }
        }
    }

    if state == State::Normal {
        out.push_str(&text[run_start..len]);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn empty() {
        assert_eq!(strip(""), "");
    }

    #[test]
    fn plain_text_is_borrowed() {
        let text = "plain text";
        assert!(matches!(strip(text), Cow::Borrowed(_)));
        assert_eq!(strip(text), "plain text");
    }

    #[test]
    fn tab_and_newline_are_kept() {
        assert_eq!(strip("a\tb\nc"), "a\tb\nc");
    }

    mod csi {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn sgr_color() {
            assert_eq!(
                strip("\x1b[31mERROR\x1b[0m: Connection failed"),
                "ERROR: Connection failed"
            );
        }

        #[test]
        fn sgr_multiple_params() {
            assert_eq!(strip("\x1b[1;38;2;20;20;20mtext"), "text");
        }

        #[test]
        fn cursor_movements() {
            assert_eq!(strip("\x1b[1Aup\x1b[2Bdown"), "updown");
            assert_eq!(strip("\x1b[2;5Htext"), "text");
            assert_eq!(strip("a\x1b[Kb"), "ab");
        }

        #[test]
        fn private_parameters() {
            // "?25l" (cursor hide) など private マーカーつきの CSI
            assert_eq!(strip("\x1b[?25ltext\x1b[?25h"), "text");
        }

        #[test]
        fn unterminated_sequence_at_end() {
            assert_eq!(strip("abc\x1b[31"), "abc");
        }

        #[test]
        fn only_sequences_produce_empty_line() {
            // 制御文字だけの行は見た目上の空行になる
            assert_eq!(strip("\x1b[31m\x1b[0m"), "");
        }
    }

    mod osc {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn terminated_by_bel() {
            assert_eq!(strip("\x1b]0;window title\x07text"), "text");
        }

        #[test]
        fn terminated_by_st() {
            assert_eq!(strip("\x1b]0;window title\x1b\\text"), "text");
        }

        #[test]
        fn hyperlink() {
            assert_eq!(
                strip("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\"),
                "link"
            );
        }

        #[test]
        fn interrupted_by_new_escape_sequence() {
            // OSC の途中で現れた ESC は新しいシーケンスを始める
            assert_eq!(strip("\x1b]0;abc\x1b[31mtext"), "text");
        }

        #[test]
        fn unterminated_sequence_at_end() {
            assert_eq!(strip("text\x1b]0;title"), "text");
        }
    }

    mod string_sequences {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn dcs() {
            assert_eq!(strip("\x1bP1;2;3abc\x1b\\text"), "text");
        }

        #[test]
        fn apc() {
            assert_eq!(strip("\x1b_custom command\x1b\\text"), "text");
        }

        #[test]
        fn sos() {
            assert_eq!(strip("\x1bXstring of text\x1b\\keep"), "keep");
        }

        #[test]
        fn pm() {
            assert_eq!(strip("\x1b^privacy message\x1b\\keep"), "keep");
        }
    }

    mod escape_sequences {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn single_char() {
            // RIS (リセット), DECSC/DECRC (カーソル保存・復帰) など
            assert_eq!(strip("\x1bctext"), "text");
            assert_eq!(strip("\x1b7text\x1b8"), "text");
            assert_eq!(strip("\x1b=text\x1b>"), "text");
        }

        #[test]
        fn charset_selection() {
            // ESC ( 0 など intermediate byte を含むシーケンス
            assert_eq!(strip("\x1b(0text\x1b(B"), "text");
        }

        #[test]
        fn lone_escape_at_end() {
            assert_eq!(strip("abc\x1b"), "abc");
        }

        #[test]
        fn lone_escape_before_multibyte_char() {
            // 不正なシーケンスの場合 ESC だけを捨て、後続の文字は残す
            assert_eq!(strip("\x1bé"), "é");
        }
    }

    mod control_characters {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn c0_control_characters() {
            assert_eq!(strip("a\x07b"), "ab");
            assert_eq!(strip("\x00\x01\x1ftext"), "text");
            assert_eq!(strip("a\rb"), "ab");
            assert_eq!(strip("a\x08b"), "ab");
        }

        #[test]
        fn delete() {
            assert_eq!(strip("a\x7fb"), "ab");
        }

        #[test]
        fn c1_control_characters() {
            // NEL (U+0085) などの C1 制御文字
            assert_eq!(strip("a\u{85}b"), "ab");
            assert_eq!(strip("a\u{9b}b"), "ab");
        }

        #[test]
        fn control_only_line_is_empty() {
            assert_eq!(strip("\x07\x1b[31m"), "");
        }
    }

    mod unicode {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn multibyte_characters_are_preserved() {
            assert_eq!(strip("日本語\x1b[31mテスト\x1b[0m"), "日本語テスト");
        }

        #[test]
        fn emoji_are_preserved() {
            assert_eq!(strip("\x1b[32m✅ ok\x1b[0m"), "✅ ok");
        }
    }

    mod issue_examples {
        use super::*;
        use regex::Regex;

        #[test]
        fn line_start_matching() {
            let plain = strip("\x1b[31mERROR\x1b[0m: Connection failed");
            assert!(Regex::new("^ERROR").unwrap().is_match(&plain));
        }

        #[test]
        fn line_end_matching() {
            let plain = strip("\x1b[31mERROR\x1b[0m: Connection failed");
            assert!(Regex::new("failed$").unwrap().is_match(&plain));
        }

        #[test]
        fn empty_line_matching() {
            let plain = strip("\x1b[31m\x1b[0m");
            assert!(Regex::new("^$").unwrap().is_match(&plain));
        }
    }
}
