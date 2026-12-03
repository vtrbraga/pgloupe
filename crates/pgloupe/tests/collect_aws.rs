//! The `aws-rds` connector against a fake `aws`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

mod support;

use std::time::Duration;

use jiff::Timestamp;
use pgloupe::collect::provider::{
    FetchError, LogProvider as _, ProviderState, Request, aws::AwsRds,
};
use support::fake_cli::{FakeCli, MemorySink, Reply};

fn provider(fake: &FakeCli) -> AwsRds {
    AwsRds::new(
        fake.program(),
        "prod-db".to_owned(),
        Some("eu-west-1".to_owned()),
        None,
    )
    .with_retry_delay(Duration::ZERO)
    .with_whole_files(false)
}

fn request() -> Request {
    Request {
        since: "2026-10-14T00:00:00Z".parse::<Timestamp>().unwrap(),
        until: None,
    }
}

fn list(files: &[(&str, i64, i64)]) -> String {
    let entries: Vec<String> = files
        .iter()
        .map(|(name, written, size)| {
            format!(r#"{{"LogFileName":"{name}","LastWritten":{written},"Size":{size}}}"#)
        })
        .collect();
    format!(r#"{{"DescribeDBLogFiles":[{}]}}"#, entries.join(","))
}

fn portion(data: &str, marker: &str, pending: bool) -> String {
    format!(
        r#"{{"LogFileData":{},"Marker":"{marker}","AdditionalDataPending":{pending}}}"#,
        serde_json::to_string(data).unwrap()
    )
}

const CUT: &str = " [Your log message was truncated]\n";

#[test]
fn a_cut_portion_is_asked_for_again_in_fewer_lines() {
    let name = "error/postgresql.log.2026-10-14-10";
    let fake = FakeCli::new("aws-cut-retry")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[(name, 1_000, 30)]))],
        )
        .on(
            &["--marker 0 --no-paginate --number-of-lines 5000"],
            vec![Reply::Out(portion("one\ntwo\n", "1:8", true))],
        )
        .on(
            &["--marker 0 --no-paginate"],
            vec![Reply::Out(portion(
                &format!("one\ntw\n{CUT}"),
                "9:99",
                true,
            ))],
        )
        .on(
            &["--marker 1:8 --no-paginate --number-of-lines 5000"],
            vec![Reply::Out(portion("three\n", "1:14", false))],
        );
    let mut sink = MemorySink::default();
    let summary = provider(&fake)
        .fetch(&request(), &mut sink, &mut ProviderState::new())
        .unwrap();
    assert_eq!(
        sink.files["error_postgresql.log.2026-10-14-10"],
        b"one\ntwo\nthree\n"
    );
    assert_eq!(summary.truncated, 0);
}

#[test]
fn a_single_line_over_the_limit_is_kept_cut_and_counted() {
    let name = "error/postgresql.log.2026-10-14-10";
    let cut = format!("a very long li\n{CUT}");
    let fake = FakeCli::new("aws-cut-line")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[(name, 1_000, 30)]))],
        )
        .on(
            &["--marker 0 --no-paginate"],
            vec![Reply::Out(portion(&cut, "1:1", false))],
        );
    let mut sink = MemorySink::default();
    let summary = provider(&fake)
        .fetch(&request(), &mut sink, &mut ProviderState::new())
        .unwrap();
    assert_eq!(
        sink.files["error_postgresql.log.2026-10-14-10"],
        cut.as_bytes()
    );
    assert_eq!(summary.truncated, 1);
    let calls = fake.calls();
    assert!(
        calls.last().unwrap().ends_with("--number-of-lines 1"),
        "{calls:?}"
    );
}

#[test]
fn files_are_listed_paged_and_written_in_order() {
    let fake = FakeCli::new("aws-basic")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[
                ("error/postgresql.log.2026-10-14-11", 2_000, 12),
                ("error/postgresql.log.2026-10-14-10", 1_000, 11),
            ]))],
        )
        .on(
            &["2026-10-14-10", "--marker 0 --no-paginate"],
            vec![Reply::Out(portion("line one\n", "1:9", true))],
        )
        .on(
            &["2026-10-14-10", "--marker 1:9 --no-paginate"],
            vec![Reply::Out(portion("two\n", "1:13", false))],
        )
        .on(
            &["2026-10-14-11", "--marker 0 --no-paginate"],
            vec![Reply::Out(portion("eleven:00\n", "2:10", false))],
        );
    let mut sink = MemorySink::default();
    let mut state = ProviderState::new();
    let summary = provider(&fake)
        .fetch(&request(), &mut sink, &mut state)
        .unwrap();
    assert_eq!(
        sink.files["error_postgresql.log.2026-10-14-10"],
        b"line one\ntwo\n"
    );
    assert_eq!(
        sink.files["error_postgresql.log.2026-10-14-11"],
        b"eleven:00\n"
    );
    assert_eq!(summary.bytes, 9 + 4 + 10);
    assert_eq!(state["marker:error/postgresql.log.2026-10-14-10"], "1:13");
    let calls = fake.calls();
    assert!(
        calls[0].contains("--region eu-west-1")
            && calls[0].contains("--db-instance-identifier prod-db"),
        "{calls:?}"
    );
    assert!(
        calls[0].contains("--file-last-written 1791936000000"),
        "{}",
        calls[0]
    );
}

#[test]
fn a_second_run_continues_from_the_marker_and_skips_finished_files() {
    let fake = FakeCli::new("aws-resume")
        .on(
            &["describe-db-log-files"],
            vec![
                Reply::Out(list(&[("log/a", 1_000, 5)])),
                Reply::Out(list(&[("log/a", 1_500, 9)])),
                Reply::Out(list(&[("log/a", 1_500, 9)])),
            ],
        )
        .on(
            &["--marker 0 --no-paginate"],
            vec![Reply::Out(portion("12345", "1:5", false))],
        )
        .on(
            &["--marker 1:5 --no-paginate"],
            vec![Reply::Out(portion("6789", "1:9", false))],
        );
    let mut sink = MemorySink::default();
    let mut state = ProviderState::new();
    let provider = provider(&fake);
    provider.fetch(&request(), &mut sink, &mut state).unwrap();
    provider.fetch(&request(), &mut sink, &mut state).unwrap();
    assert_eq!(sink.files["log_a"], b"123456789");
    let before = fake.calls().len();
    let summary = provider.fetch(&request(), &mut sink, &mut state).unwrap();
    assert_eq!(summary.bytes, 0, "nothing new");
    assert_eq!(
        fake.calls().len(),
        before + 1,
        "only the listing was asked for"
    );
}

#[test]
fn a_file_that_shrank_is_started_again_and_said_so() {
    let fake = FakeCli::new("aws-shrink")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[("log/a", 9_000, 3)]))],
        )
        .on(
            &["--marker 0 --no-paginate"],
            vec![Reply::Out(portion("new", "1:3", false))],
        );
    let mut sink = MemorySink::default();
    sink.files
        .insert("log_a".to_owned(), b"old content that was longer".to_vec());
    let mut state = ProviderState::new();
    state.insert("marker:log/a".to_owned(), "1:27".to_owned());
    let summary = provider(&fake)
        .fetch(&request(), &mut sink, &mut state)
        .unwrap();
    assert_eq!(sink.files["log_a"], b"new");
    assert_eq!(summary.restarted, ["log_a"]);
}

#[test]
fn throttling_is_retried_and_other_failures_say_what_to_do() {
    let throttled = Reply::Fail { code: 254, stderr: "An error occurred (Throttling) when calling the DescribeDBLogFiles operation: Rate exceeded".to_owned() };
    let fake = FakeCli::new("aws-throttle").on(
        &["describe-db-log-files"],
        vec![throttled, Reply::Out(list(&[]))],
    );
    let mut sink = MemorySink::default();
    provider(&fake)
        .fetch(&request(), &mut sink, &mut ProviderState::new())
        .unwrap();
    assert_eq!(fake.calls().len(), 2);

    let denied = Reply::Fail {
        code: 254,
        stderr: "An error occurred (AccessDenied) when calling the DescribeDBLogFiles operation"
            .to_owned(),
    };
    let fake = FakeCli::new("aws-denied").on(&["describe-db-log-files"], vec![denied]);
    let err = provider(&fake)
        .fetch(
            &request(),
            &mut MemorySink::default(),
            &mut ProviderState::new(),
        )
        .err()
        .unwrap();
    assert!(
        err.to_string().contains("rds:DownloadDBLogFilePortion"),
        "{err}"
    );
}

#[test]
fn a_marker_that_never_advances_is_an_error_not_a_loop() {
    let fake = FakeCli::new("aws-stuck")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[("log/a", 1, 100)]))],
        )
        .on(
            &["--marker 0 --no-paginate"],
            vec![Reply::Out(portion("", "0", true))],
        );
    let err = provider(&fake)
        .fetch(
            &request(),
            &mut MemorySink::default(),
            &mut ProviderState::new(),
        )
        .err()
        .unwrap();
    assert!(err.to_string().contains("does not advance"), "{err}");
}

#[test]
fn hostile_file_names_stay_inside_the_sink() {
    let fake = FakeCli::new("aws-names")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[("../../etc/cron.d/x", 1, 2)]))],
        )
        .on(
            &["--marker 0 --no-paginate"],
            vec![Reply::Out(portion("ok", "1:2", false))],
        );
    let mut sink = MemorySink::default();
    provider(&fake)
        .fetch(&request(), &mut sink, &mut ProviderState::new())
        .unwrap();
    assert_eq!(sink.files.len(), 1);
    for name in sink.files.keys() {
        assert!(!name.contains('/') && !name.contains('\\'), "{name}");
    }
}

#[test]
fn a_missing_cli_and_expired_credentials_explain_themselves() {
    let missing = AwsRds::new("/nonexistent/aws".into(), "x".to_owned(), None, None);
    assert!(matches!(
        missing.check(),
        Err(FetchError::MissingCli { .. })
    ));

    let fake = FakeCli::new("aws-check")
        .on(
            &["--version"],
            vec![Reply::Out("aws-cli/2.17.0\n".to_owned())],
        )
        .on(
            &["sts get-caller-identity"],
            vec![Reply::Fail {
                code: 255,
                stderr:
                    "An error occurred (ExpiredToken) when calling the GetCallerIdentity operation"
                        .to_owned(),
            }],
        );
    let err = provider(&fake).check().unwrap_err().to_string();
    assert!(err.contains("sign in again"), "{err}");
    assert!(!provider(&fake).experimental());
}

fn hour_files(count: usize) -> Vec<(String, i64, i64)> {
    (0..count)
        .map(|h| {
            (
                format!("error/postgresql.log.2026-10-14-{h:02}"),
                1_000 + i64::try_from(h).unwrap(),
                8,
            )
        })
        .collect()
}

fn many_files(label: &str, count: usize) -> FakeCli {
    let files = hour_files(count);
    let named: Vec<(&str, i64, i64)> = files.iter().map(|(n, w, s)| (n.as_str(), *w, *s)).collect();
    let mut fake =
        FakeCli::new(label).on(&["describe-db-log-files"], vec![Reply::Out(list(&named))]);
    for h in 0..count {
        let name = format!("2026-10-14-{h:02} --marker");
        fake = fake
            .on(
                &[&format!("{name} 0 --no-paginate")],
                vec![Reply::Out(portion(&format!("{h:02}a\n"), "1:4", true))],
            )
            .on(
                &[&format!("{name} 1:4 --no-paginate")],
                vec![Reply::Out(portion(&format!("{h:02}b\n"), "1:8", false))],
            );
    }
    fake
}

#[test]
fn several_files_at_once_give_the_same_result_as_one_at_a_time() {
    let mut results = Vec::new();
    for jobs in [1, 4, 16] {
        let fake = many_files(&format!("aws-jobs-{jobs}"), 9);
        let mut sink = MemorySink::default();
        let mut state = ProviderState::new();
        let summary = provider(&fake)
            .with_jobs(jobs)
            .fetch(&request(), &mut sink, &mut state)
            .unwrap();
        assert_eq!(summary.bytes, 9 * 8);
        assert_eq!(summary.files.len(), 9);
        assert_eq!(summary.files[0], "error_postgresql.log.2026-10-14-00");
        assert_eq!(summary.files[8], "error_postgresql.log.2026-10-14-08");
        assert_eq!(
            sink.files["error_postgresql.log.2026-10-14-05"],
            b"05a\n05b\n"
        );
        results.push((sink.files, state, summary));
    }
    assert!(
        results.windows(2).all(|w| w[0] == w[1]),
        "jobs changed the outcome"
    );
}

#[test]
fn a_failing_file_reports_the_first_failure_and_keeps_finished_files() {
    let files = hour_files(3);
    let named: Vec<(&str, i64, i64)> = files.iter().map(|(n, w, s)| (n.as_str(), *w, *s)).collect();
    let denied = || Reply::Fail {
        code: 254,
        stderr:
            "An error occurred (AccessDenied) when calling the DownloadDBLogFilePortion operation"
                .to_owned(),
    };
    let fake = FakeCli::new("aws-fail2")
        .on(&["describe-db-log-files"], vec![Reply::Out(list(&named))])
        .on(
            &["2026-10-14-00 --marker 0"],
            vec![Reply::Out(portion("00\n", "1:3", false))],
        )
        .on(&["2026-10-14-01 --marker 0"], vec![denied()])
        .on(&["2026-10-14-02 --marker 0"], vec![denied()]);
    let mut sink = MemorySink::default();
    let mut state = ProviderState::new();
    let err = provider(&fake)
        .with_jobs(4)
        .fetch(&request(), &mut sink, &mut state)
        .err()
        .unwrap();
    assert!(
        err.to_string().contains("rds:DownloadDBLogFilePortion"),
        "{err}"
    );
    assert_eq!(sink.files["error_postgresql.log.2026-10-14-00"], b"00\n");
    assert_eq!(state["size:error/postgresql.log.2026-10-14-00"], "8");
    assert!(!state.contains_key("size:error/postgresql.log.2026-10-14-01"));
}

#[test]
fn the_hour_that_ended_before_since_is_not_downloaded() {
    let fake = FakeCli::new("aws-since")
        .on(
            &["describe-db-log-files"],
            vec![Reply::Out(list(&[
                ("error/postgresql.log.2026-10-13-23", 1_000, 5),
                ("error/postgresql.log.2026-10-14-00", 2_000, 5),
            ]))],
        )
        .on(
            &["2026-10-14-00 --marker 0"],
            vec![Reply::Out(portion("kept\n", "1:5", false))],
        );
    let mut sink = MemorySink::default();
    provider(&fake)
        .fetch(&request(), &mut sink, &mut ProviderState::new())
        .unwrap();
    assert_eq!(sink.files.len(), 1);
    assert!(
        fake.calls().iter().all(|c| !c.contains("2026-10-13-23 ")),
        "{:?}",
        fake.calls()
    );
}

mod whole_files {
    use std::{
        sync::{Arc, Mutex},
        thread,
    };

    use super::*;

    type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

    /// A local stand-in for the RDS endpoint: replies in order, then `500`.
    struct Endpoint {
        base: String,
        seen: Seen,
    }

    fn endpoint(replies: Vec<(u16, Vec<u8>)>) -> Endpoint {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let seen: Seen = Arc::default();
        let log = Arc::clone(&seen);
        thread::spawn(move || {
            let mut replies = replies.into_iter();
            for request in server.incoming_requests() {
                let headers = request
                    .headers()
                    .iter()
                    .map(|h| (h.field.to_string().to_lowercase(), h.value.to_string()))
                    .collect();
                log.lock()
                    .unwrap()
                    .push((request.url().to_owned(), headers));
                let (code, body) = replies.next().unwrap_or((500, Vec::new()));
                drop(request.respond(tiny_http::Response::from_data(body).with_status_code(code)));
            }
        });
        Endpoint { base, seen }
    }

    fn credentials() -> Reply {
        Reply::Out(
            r#"{"Version":1,"AccessKeyId":"AKIDTEST","SecretAccessKey":"secret","SessionToken":"tok"}"#
                .to_owned(),
        )
    }

    #[test]
    fn a_finished_hour_comes_in_one_signed_request_and_non_utf8_bytes_survive() {
        let name = "error/postgresql.log.2026-10-14-10";
        let fake = FakeCli::new("aws-whole")
            .on(
                &["describe-db-log-files"],
                vec![Reply::Out(list(&[(name, 1_000, 14)]))],
            )
            .on(&["configure export-credentials"], vec![credentials()]);
        let server = endpoint(vec![(200, b"line one\n\xffbad\n".to_vec())]);
        let provider = provider(&fake)
            .with_whole_files(true)
            .with_endpoint(server.base.clone());
        let mut sink = MemorySink::default();
        let mut state = ProviderState::new();
        provider.fetch(&request(), &mut sink, &mut state).unwrap();
        assert_eq!(
            sink.files["error_postgresql.log.2026-10-14-10"],
            b"line one\n\xffbad\n"
        );
        assert_eq!(state[&format!("marker:{name}")], "whole");
        assert!(
            fake.calls()
                .iter()
                .all(|c| !c.contains("download-db-log-file-portion")),
            "no portion was asked for"
        );
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let (path, headers) = &seen[0];
        assert_eq!(
            path,
            "/v13/downloadCompleteLogFile/prod-db/error/postgresql.log.2026-10-14-10"
        );
        let header = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let auth = header("authorization").unwrap();
        assert!(
            auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDTEST/"),
            "{auth}"
        );
        assert!(auth.contains("/eu-west-1/rds/aws4_request"), "{auth}");
        assert!(auth.contains("x-amz-security-token"), "{auth}");
        assert_eq!(header("x-amz-security-token"), Some("tok"));
        drop(seen);
        let again = provider.fetch(&request(), &mut sink, &mut state).unwrap();
        assert_eq!(again.bytes, 0, "an unchanged file is not fetched again");
        assert_eq!(server.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_whole_file_that_grew_is_fetched_again_from_the_start() {
        let name = "log/postgresql.log.2026-10-14-10";
        let fake = FakeCli::new("aws-whole-grew")
            .on(
                &["describe-db-log-files"],
                vec![
                    Reply::Out(list(&[(name, 1_000, 5)])),
                    Reply::Out(list(&[(name, 1_500, 9)])),
                ],
            )
            .on(&["configure export-credentials"], vec![credentials()]);
        let server = endpoint(vec![(200, b"12345".to_vec()), (200, b"123456789".to_vec())]);
        let provider = provider(&fake)
            .with_whole_files(true)
            .with_endpoint(server.base.clone());
        let mut sink = MemorySink::default();
        let mut state = ProviderState::new();
        provider.fetch(&request(), &mut sink, &mut state).unwrap();
        let summary = provider.fetch(&request(), &mut sink, &mut state).unwrap();
        assert_eq!(sink.files["log_postgresql.log.2026-10-14-10"], b"123456789");
        assert_eq!(summary.restarted, ["log_postgresql.log.2026-10-14-10"]);
    }

    #[test]
    fn a_file_still_being_written_keeps_using_portions() {
        let fake = FakeCli::new("aws-whole-open")
            .on(
                &["describe-db-log-files"],
                vec![Reply::Out(list(&[("error/postgresql.log", 1_000, 5)]))],
            )
            .on(
                &["--marker 0 --no-paginate"],
                vec![Reply::Out(portion("12345", "1:5", false))],
            );
        let server = endpoint(Vec::new());
        let provider = provider(&fake)
            .with_whole_files(true)
            .with_endpoint(server.base.clone());
        let mut sink = MemorySink::default();
        provider
            .fetch(&request(), &mut sink, &mut ProviderState::new())
            .unwrap();
        assert_eq!(sink.files["error_postgresql.log"], b"12345");
        assert!(server.seen.lock().unwrap().is_empty());
        assert!(
            fake.calls()
                .iter()
                .all(|c| !c.contains("export-credentials"))
        );
    }

    #[test]
    fn a_refused_request_falls_back_to_portions_for_every_file() {
        let fake = FakeCli::new("aws-whole-403")
            .on(
                &["describe-db-log-files"],
                vec![Reply::Out(list(&[
                    ("log/postgresql.log.2026-10-14-10", 1_000, 5),
                    ("log/postgresql.log.2026-10-14-11", 2_000, 5),
                ]))],
            )
            .on(&["configure export-credentials"], vec![credentials()])
            .on(
                &["2026-10-14-10 --marker 0 --no-paginate"],
                vec![Reply::Out(portion("ten\n", "1:4", false))],
            )
            .on(
                &["2026-10-14-11 --marker 0 --no-paginate"],
                vec![Reply::Out(portion("eleven\n", "1:7", false))],
            );
        let server = endpoint(vec![(403, Vec::new())]);
        let mut sink = MemorySink::default();
        let mut state = ProviderState::new();
        provider(&fake)
            .with_whole_files(true)
            .with_jobs(1)
            .with_endpoint(server.base.clone())
            .fetch(&request(), &mut sink, &mut state)
            .unwrap();
        assert_eq!(sink.files["log_postgresql.log.2026-10-14-10"], b"ten\n");
        assert_eq!(sink.files["log_postgresql.log.2026-10-14-11"], b"eleven\n");
        assert_eq!(state["marker:log/postgresql.log.2026-10-14-10"], "1:4");
        assert_eq!(
            server.seen.lock().unwrap().len(),
            1,
            "the second file does not try the refused request again"
        );
    }
}
