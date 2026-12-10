use std::{
    collections::hash_map::DefaultHasher,
    hash::Hasher,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::Result;
use async_trait::async_trait;
use futures::{AsyncBufReadExt, TryStreamExt};
use jiff::Timestamp;
use k8s_openapi::api::core::v1::Pod;
use kube::{api::LogParams, Api};
use regex::Regex;
use tokio::time;

use crate::{
    ansi::strip,
    kube::KubeClient,
    logger,
    workers::kube::{color::fg::Color, InfiniteWorker},
};

use super::{log_collector::LogBuffer, log_content::LogContent};

#[derive(Debug, Clone, Copy, Default)]
pub enum LogPrefixType {
    OnlyContainer,
    #[default]
    PodAndContainer,
    All,
}

#[derive(Clone, Copy)]
struct PrefixColor {
    pub pod: Color,
    pub container: Color,
}

const PREFIX_COLOR_LIST: [PrefixColor; 6] = [
    PrefixColor {
        pod: Color::LightGreen,
        container: Color::Green,
    },
    PrefixColor {
        pod: Color::LightYellow,
        container: Color::Yellow,
    },
    PrefixColor {
        pod: Color::LightBlue,
        container: Color::Blue,
    },
    PrefixColor {
        pod: Color::LightMagenta,
        container: Color::Magenta,
    },
    PrefixColor {
        pod: Color::LightCyan,
        container: Color::Cyan,
    },
    PrefixColor {
        pod: Color::White,
        container: Color::Gray,
    },
];

#[derive(Default, Clone)]
pub struct LogStreamerOptions {
    pub prefix_type: LogPrefixType,
    pub include_log: Option<Vec<Regex>>,
    pub exclude_log: Option<Vec<Regex>>,
}

impl LogStreamerOptions {
    /// ログ行がフィルターにマッチする（表示対象になる）かどうかを返す。
    ///
    /// 見た目の文字列に対してマッチさせるため、マッチング前に ANSI
    /// エスケープシーケンスと制御文字を取り除く。取り除いた文字列は
    /// マッチングにだけ使い、表示には元の文字列を使う。
    fn matches(&self, content: &str) -> bool {
        if self.include_log.is_none() && self.exclude_log.is_none() {
            return true;
        }

        let plain = strip(content);

        let is_excluded = self
            .exclude_log
            .as_ref()
            .is_some_and(|exclude| exclude.iter().any(|re| re.is_match(&plain)));

        if is_excluded {
            return false;
        }

        let Some(include) = &self.include_log else {
            return true;
        };

        include.iter().any(|re| re.is_match(&plain))
    }
}

#[derive(Clone)]
pub struct LogStreamerTarget {
    pub namespace: String,
    pub pod_name: String,
    pub container_name: String,
}

#[derive(Clone)]
pub struct LogStreamer {
    client: KubeClient,
    log_buffer: LogBuffer,
    is_terminated: Arc<AtomicBool>,
    target: LogStreamerTarget,
    options: LogStreamerOptions,
}

#[async_trait]
impl InfiniteWorker for LogStreamer {
    async fn run(&self) {
        let mut interval = tokio::time::interval(time::Duration::from_secs(3));

        let mut last_timestamp: Option<Timestamp> = None;

        let prefix = self.log_prefix();

        self.send_started_message().await;

        loop {
            interval.tick().await;

            let result = self.fetch(&prefix, &mut last_timestamp).await;

            if let Err(err) = result {
                logger!(error, "{}", err)
            } else if self.is_terminated.load(Ordering::Relaxed) {
                // 正常終了は下記2パターン確認しているため、
                // コンテナ終了時のみループを抜ける処理を組み込む。
                //   - コンテナが終了している
                //   - 長時間実行
                break;
            }
        }

        self.send_finished_message().await;
    }
}

impl LogStreamer {
    pub fn new(
        client: KubeClient,
        log_buffer: LogBuffer,
        is_terminated: Arc<AtomicBool>,
        target: LogStreamerTarget,
    ) -> Self {
        Self {
            client,
            log_buffer,
            is_terminated,
            target,
            options: LogStreamerOptions::default(),
        }
    }

    pub fn options(mut self, options: LogStreamerOptions) -> Self {
        self.options = options;
        self
    }

    async fn fetch(&self, prefix: &str, last_timestamp: &mut Option<Timestamp>) -> Result<()> {
        let log_params = self.log_params(last_timestamp);

        let api: Api<Pod> = Api::namespaced(self.client.to_client(), self.namespace());

        let mut logs = api.log_stream(self.pod_name(), &log_params).await?.lines();

        while let Some(line) = logs.try_next().await? {
            let mut buf = self.log_buffer.lock().await;

            if let Some((ts_str, content)) = line.split_once(' ') {
                if let Ok(ts) = ts_str.parse::<Timestamp>() {
                    if last_timestamp.is_some_and(|lts| ts <= lts) {
                        continue;
                    }

                    if !self.options.matches(content) {
                        continue;
                    }

                    buf.push(LogContent {
                        prefix: prefix.to_string(),
                        content: content.to_string(),
                    });

                    *last_timestamp = Some(ts);
                    continue;
                }
            }

            if !self.options.matches(&line) {
                continue;
            }

            buf.push(LogContent {
                prefix: prefix.to_string(),
                content: line.to_string(),
            });
        }

        Ok(())
    }

    async fn send_started_message(&self) {
        let sign = Color::LightGreen.wrap("+");

        let mut buf = self.log_buffer.lock().await;

        buf.push(LogContent {
            prefix: sign,
            content: self.log_prefix_content(),
        });
    }

    async fn send_finished_message(&self) {
        let sign = Color::LightRed.wrap("-");

        let mut buf = self.log_buffer.lock().await;

        buf.push(LogContent {
            prefix: sign,
            content: self.log_prefix_content(),
        });
    }

    fn log_prefix_content(&self) -> String {
        use LogPrefixType::*;

        let prefix_color = self.log_prefix_color();

        match self.options.prefix_type {
            OnlyContainer => prefix_color.container.wrap(self.container_name()),
            PodAndContainer => {
                let container_name = prefix_color.container.wrap(self.container_name());
                let pod_name = prefix_color.pod.wrap(self.pod_name());

                prefix_color
                    .pod
                    .wrap(format!("{} {}", pod_name, container_name))
            }
            All => {
                let container_name = prefix_color.container.wrap(self.container_name());
                let pod_name = prefix_color.pod.wrap(self.pod_name());

                prefix_color.pod.wrap(format!(
                    "{} {} {}",
                    self.namespace(),
                    pod_name,
                    container_name
                ))
            }
        }
    }

    fn log_prefix(&self) -> String {
        use LogPrefixType::*;

        let prefix_color = self.log_prefix_color();
        match self.options.prefix_type {
            OnlyContainer => {
                let open_bracket = prefix_color.container.wrap("[");
                let close_bracket = prefix_color.container.wrap("]");

                format!(
                    "{}{}{}",
                    open_bracket,
                    self.log_prefix_content(),
                    close_bracket
                )
            }
            PodAndContainer | All => {
                let open_bracket = prefix_color.pod.wrap("[");
                let close_bracket = prefix_color.pod.wrap("]");
                format!(
                    "{}{}{}",
                    open_bracket,
                    self.log_prefix_content(),
                    close_bracket
                )
            }
        }
    }

    fn log_prefix_color(&self) -> PrefixColor {
        use LogPrefixType::*;

        let index = match self.options.prefix_type {
            OnlyContainer => {
                let mut hash = DefaultHasher::new();
                hash.write(self.container_name().as_bytes());
                hash.write_u8(0xff);

                hash.finish() as usize
            }
            PodAndContainer | All => {
                let mut hash = DefaultHasher::new();
                hash.write(self.pod_name().as_bytes());
                hash.write_u8(0xff);

                hash.finish() as usize
            }
        };

        PREFIX_COLOR_LIST[index % PREFIX_COLOR_LIST.len()]
    }

    fn log_params(&self, last_timestamp: &Option<Timestamp>) -> LogParams {
        LogParams {
            follow: true,
            container: Some(self.container_name().to_string()),
            timestamps: true,
            since_time: *last_timestamp,
            ..Default::default()
        }
    }

    fn namespace(&self) -> &str {
        &self.target.namespace
    }

    fn pod_name(&self) -> &str {
        &self.target.pod_name
    }

    fn container_name(&self) -> &str {
        &self.target.container_name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(include: Option<Vec<Regex>>, exclude: Option<Vec<Regex>>) -> LogStreamerOptions {
        LogStreamerOptions {
            prefix_type: LogPrefixType::default(),
            include_log: include,
            exclude_log: exclude,
        }
    }

    fn regexes(patterns: &[&str]) -> Option<Vec<Regex>> {
        Some(patterns.iter().map(|p| Regex::new(p).unwrap()).collect())
    }

    mod no_filter {
        use super::*;

        #[test]
        fn フィルターがないときすべての行がマッチする() {
            let opt = options(None, None);
            assert!(opt.matches("any log line"));
            assert!(opt.matches("\x1b[31mcolored\x1b[0m"));
        }
    }

    mod include {
        use super::*;

        #[test]
        fn プレーンな行にマッチする() {
            let opt = options(regexes(&["ERROR"]), None);
            assert!(opt.matches("ERROR: something failed"));
            assert!(!opt.matches("INFO: all good"));
        }

        #[test]
        fn エスケープシーケンスを含む行でも見た目どおりにマッチする() {
            let opt = options(regexes(&["^ERROR"]), None);
            assert!(opt.matches("\x1b[31mERROR\x1b[0m: Connection failed"));
        }

        #[test]
        fn 行末のマッチがエスケープシーケンスに邪魔されない() {
            let opt = options(regexes(&["failed$"]), None);
            assert!(opt.matches("\x1b[31mERROR\x1b[0m: Connection failed"));
        }

        #[test]
        fn 制御文字だけの行は空行としてマッチする() {
            let opt = options(regexes(&["^$"]), None);
            assert!(opt.matches("\x1b[31m\x1b[0m"));
        }

        #[test]
        fn マッチしないとき表示対象にならない() {
            let opt = options(regexes(&["^ERROR"]), None);
            assert!(!opt.matches("\x1b[32mINFO\x1b[0m: everything fine"));
        }
    }

    mod exclude {
        use super::*;

        #[test]
        fn エスケープシーケンスを含む行でも見た目どおりに除外する() {
            let opt = options(None, regexes(&["DEBUG"]));
            assert!(!opt.matches("\x1b[36mDEBUG\x1b[0m: noisy"));
            assert!(opt.matches("\x1b[31mERROR\x1b[0m: important"));
        }

        #[test]
        fn includeよりexcludeが優先される() {
            let opt = options(regexes(&["ERROR"]), regexes(&["verbose"]));
            assert!(!opt.matches("\x1b[31mERROR\x1b[0m: verbose mode on"));
            assert!(opt.matches("\x1b[31mERROR\x1b[0m: plain failure"));
        }
    }

    mod control_characters {
        use super::*;

        #[test]
        fn 制御文字がマッチを邪魔しない() {
            let opt = options(regexes(&["^ERROR"]), None);
            assert!(opt.matches("\x07ERROR: bell before"));
        }

        #[test]
        fn oscシーケンスがマッチを邪魔しない() {
            let opt = options(regexes(&["^ERROR"]), None);
            assert!(opt.matches("\x1b]0;title\x07ERROR: osc before"));
        }
    }
}
