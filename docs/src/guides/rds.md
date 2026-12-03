# Amazon RDS

You need the `aws` CLI signed in, a database role that can read statistics, and these settings in the parameter group. `pgloupe doctor` checks all of them and says what is missing.

| Setting | Why |
|---|---|
| `log_min_duration_statement` (for example `250`) | without durations the log has no slow statements |
| `log_lock_waits = on` | lock waits, and who held the lock |
| `log_temp_files = 0` | temp-file spills |
| `log_checkpoints = on`, `log_autovacuum_min_duration` (for example `1000`) | maintenance |
| `log_connections`, `log_disconnections = on` | sessions and logins |
| `track_io_timing = on` | I/O time in `pg_stat_statements` |
| `pg_stat_statements` in `shared_preload_libraries` | the statistics (a reboot applies it) |

Grant the role `pg_monitor` (or `pg_read_all_stats`) so it can see other users' query text.

## One command

```bash
export PGLOUPE_DSN='postgres://me@my-db.abc.us-east-1.rds.amazonaws.com:5432/postgres'  # password: PGPASSWORD or ~/.pgpass
pgloupe doctor --vendor rds
pgloupe export --provider aws-rds --instance my-db --since 24h --out export/ --report report.html
```

`export` checks the server, takes a snapshot, downloads the logs and builds the report in one go.

## Good to know

- RDS logs are hourly files named `error/postgresql.log.<date>-<hour>`. pgloupe downloads them resumably and notices when a file was rewritten.
- RDS ships `log_line_prefix` without the application name and SQLSTATE; the report says which columns that leaves empty. RDS for PostgreSQL 16 also allows `%m:%r:%u@%d:[%p]:%l:%e:%s:%v:%x:%c:%q%a:`, which carries both: if your parameter group's allowed values for `log_line_prefix` include it, set it there (dynamic, no reboot). Older engine versions may not offer it. `doctor` suggests it and pgloupe infers it. The hourly file in which you switch holds both shapes: inference may fail, and if it succeeds the lines in the less common shape are skipped, so pass `--prefix` for that file.
- Finished hourly files are downloaded whole, in one signed request each. This needs a region (`--region` or `AWS_REGION`), the `rds:DownloadCompleteDBLogFile` permission and an AWS CLI with `configure export-credentials`; without them the fetch says so once and downloads portion by portion, as it always does for the hour still being written. `--no-whole-files` asks for portions outright.
- RDS returns at most 1 MB per portion and ends a cut one with the line `[Your log message was truncated]`. pgloupe asks for a cut portion again in fewer lines, so only a single line over 1 MB stays cut; the fetch warns with how many. When reading a log that has these markers (one fetched by an older pgloupe, say), pgloupe counts them, leaves them out of prefix inference and keeps the context and statement of the entry they follow.
- A heavily-used database can overflow `pg_stat_statements.max` many times over. The report says how many eviction rounds happened, estimates the entries lost and, when it can, names the cause (see [evictions](../concepts/reading-the-report.md#evictions)).
- The logs on a managed server often catch little (no durations, no lock waits). The report then leans on `pg_stat_statements` and `pg_stat_database`, and says what the log did not record.
