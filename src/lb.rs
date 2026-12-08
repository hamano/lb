//! Common benchmark framework for LDAP operations

use async_trait::async_trait;
use clap::Args;
use histogram::Histogram;
use ldap3::LdapConnAsync;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::time::Duration;

#[derive(Debug, Args, Clone)]
pub struct CommonArgs {
    /// Number of parallel tasks
    #[arg(short, long, global = true, default_value_t = 2)]
    pub concurrency: usize,
    /// Number of threads that run the tasks (default: one per task, at
    /// most one per CPU)
    #[arg(long, global = true)]
    pub threads: Option<usize>,
    /// Number of entries to work on (cn=0 .. cn=N-1), and number of requests
    #[arg(short, long, global = true, default_value_t = 10)]
    pub number: usize,
    /// Keep sending requests for this many seconds instead of --number times
    #[arg(short = 't', long = "time", global = true, value_name = "SECONDS")]
    pub time: Option<f64>,
    /// Give up on a request that has no response after this many seconds
    /// (0: wait forever)
    #[arg(long, global = true, value_name = "SECONDS", default_value_t = 60.0)]
    pub timeout: f64,
    /// Print the results as one JSON object
    #[arg(long, global = true)]
    pub json: bool,
    /// DN to bind as.  The bind benchmark binds as cn=<index> under its parent
    #[arg(short = 'D', long, global = true, default_value_t = String::from("cn=Manager,dc=example,dc=com"))]
    pub bind_dn: String,
    /// Password of the bind DN (of the entries for the bind benchmark)
    #[arg(short = 'w', long, global = true, default_value_t = String::from("secret"))]
    pub bind_pw: String,
    /// Base DN the entries are placed under
    #[arg(short = 'b', long, global = true, default_value_t = String::from("dc=example,dc=com"))]
    pub base_dn: String,
    /// LDAP URL of the server, e.g. ldap://localhost/ or ldaps://ldap.example.com:636/
    #[arg(index = 1, value_name = "URL")]
    pub url: String,
}

/// Split `total` into `parts` contiguous ranges and return the `i`th one
fn split_range(total: usize, parts: usize, i: usize) -> (usize, usize) {
    let base = total / parts;
    let remainder = total % parts;
    let start = i * base + i.min(remainder);
    let end = start + base + if i < remainder { 1 } else { 0 };
    (start, end)
}

/// Number of threads for `concurrency` tasks: one for each task, at most one
/// per CPU.  With more tasks than CPUs the tasks share the threads.
pub fn thread_count(common: &CommonArgs) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let threads = common
        .threads
        .unwrap_or_else(|| common.concurrency.min(cpus));
    threads.clamp(1, common.concurrency.max(1))
}

/// Trait for args that contain CommonArgs
pub trait HasCommonArgs {
    fn common(&self) -> &CommonArgs;
}

/// Why a request failed.  The requests are counted by `reason`; `detail` is
/// shown for the first few of them.
pub struct Failure {
    pub reason: String,
    pub detail: String,
}

impl Failure {
    pub fn new(reason: &str, detail: impl Into<String>) -> Self {
        Failure {
            reason: reason.to_string(),
            detail: detail.into(),
        }
    }
}

/// A result code other than success is a failure
pub fn check_rc(res: &ldap3::LdapResult) -> Result<(), Failure> {
    if res.rc == 0 {
        Ok(())
    } else {
        Err(Failure {
            reason: format!("rc={}", res.rc),
            detail: res.text.clone(),
        })
    }
}

impl From<ldap3::LdapError> for Failure {
    fn from(e: ldap3::LdapError) -> Self {
        let reason = match e {
            ldap3::LdapError::Timeout { .. } => "timeout",
            ldap3::LdapError::Io { .. } => "io",
            _ => "error",
        };
        Failure::new(reason, e.to_string())
    }
}

/// Failures are counted in the report; only the first few are printed, so
/// that a run where everything fails does not flood the terminal.
const SHOWN_FAILURES: usize = 10;
static FAILURES_SHOWN: AtomicUsize = AtomicUsize::new(0);

// Histogram configuration
pub const HISTOGRAM_GROUPING_POWER: u8 = 7;
pub const HISTOGRAM_MAX_VALUE_POWER: u8 = 32;

/// Result from a single task
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TaskResult {
    pub tid: usize,
    pub count: usize,
    pub success: usize,
    pub start_time: Instant,
    pub end_time: Instant,
    pub histogram_data: Vec<u64>,
    /// Number of failed requests by reason
    pub errors: BTreeMap<String, usize>,
}

impl TaskResult {
    #[allow(dead_code)]
    pub fn elapsed_time(&self) -> f64 {
        self.end_time.duration_since(self.start_time).as_secs_f64()
    }
}

/// Base structure for benchmark jobs
pub struct BaseJob {
    pub tid: usize,
    pub ldap: Option<ldap3::Ldap>,
    pub count: usize,
    pub success: usize,
    pub histogram: Histogram,
    pub start_index: usize,
    pub end_index: usize,
    /// Number of requests this task sends (ignored with a time limit)
    pub num_requests: usize,
    /// Stop after this long instead of after `num_requests`
    pub time_limit: Option<Duration>,
    /// Give up on a request after this long
    pub timeout: Option<Duration>,
    /// Number of failed requests by reason
    pub errors: BTreeMap<String, usize>,
}

impl BaseJob {
    pub fn new(tid: usize) -> Self {
        BaseJob {
            tid,
            ldap: None,
            count: 0,
            success: 0,
            histogram: Histogram::new(HISTOGRAM_GROUPING_POWER, HISTOGRAM_MAX_VALUE_POWER)
                .expect("Failed to create histogram"),
            start_index: 0,
            end_index: 0,
            num_requests: 0,
            time_limit: None,
            timeout: None,
            errors: BTreeMap::new(),
        }
    }

    /// Entry index for the next request of a sequential job.  It walks the
    /// task's own range and starts over when there are more requests than
    /// entries.
    pub fn seq_index(&self) -> usize {
        let len = self.end_index - self.start_index;
        if len == 0 {
            self.start_index
        } else {
            self.start_index + self.count % len
        }
    }

    pub fn set_index_range(&mut self, start: usize, end: usize) {
        self.start_index = start;
        self.end_index = end;
    }

    pub async fn connect(&mut self, url: &str) -> bool {
        match LdapConnAsync::new(url).await {
            Ok((conn, ldap)) => {
                ldap3::drive!(conn);
                self.ldap = Some(ldap);
                true
            }
            Err(e) => {
                eprintln!("task[{}]: failed to connect: {}", self.tid, e);
                false
            }
        }
    }

    pub async fn bind(&mut self, bind_dn: &str, bind_pw: &str) -> bool {
        if let Some(ref mut ldap) = self.ldap {
            match ldap.simple_bind(bind_dn, bind_pw).await {
                Ok(result) => {
                    if result.rc != 0 {
                        eprintln!("task[{}]: bind error: {}", self.tid, result.text);
                        return false;
                    }
                    true
                }
                Err(e) => {
                    eprintln!("task[{}]: bind error: {}", self.tid, e);
                    false
                }
            }
        } else {
            false
        }
    }

    pub async fn unbind(&mut self) {
        if let Some(ref mut ldap) = self.ldap {
            let _ = ldap.unbind().await;
        }
    }

    /// The connection for the next request, with the request timeout set
    pub fn ldap(&mut self) -> Option<&mut ldap3::Ldap> {
        let timeout = self.timeout;
        let ldap = self.ldap.as_mut()?;
        if let Some(timeout) = timeout {
            ldap.with_timeout(timeout);
        }
        Some(ldap)
    }

    pub fn record_latency(&mut self, duration_us: u64) {
        let _ = self.histogram.increment(duration_us);
    }

    /// Record a request that was sent at `start`: its latency and, when it
    /// failed, the reason.  Returns whether it succeeded.
    pub fn done(&mut self, start: Instant, outcome: Result<(), Failure>) -> bool {
        self.record_latency(start.elapsed().as_micros() as u64);
        match outcome {
            Ok(()) => true,
            Err(f) => {
                if FAILURES_SHOWN.fetch_add(1, Ordering::Relaxed) < SHOWN_FAILURES {
                    if f.detail.is_empty() {
                        eprintln!("task[{}]: request failed: {}", self.tid, f.reason);
                    } else {
                        eprintln!("task[{}]: request failed: {}: {}", self.tid, f.reason, f.detail);
                    }
                }
                *self.errors.entry(f.reason).or_insert(0) += 1;
                false
            }
        }
    }

    pub fn to_result(&self, start_time: Instant, end_time: Instant) -> TaskResult {
        TaskResult {
            tid: self.tid,
            count: self.count,
            success: self.success,
            start_time,
            end_time,
            histogram_data: self.histogram.as_slice().to_vec(),
            errors: self.errors.clone(),
        }
    }
}

/// Trait for benchmark jobs
#[async_trait]
pub trait Job: Send + 'static {
    type Args: HasCommonArgs + Clone + Send + Sync + 'static;

    /// Operation name used in the report
    const NAME: &'static str;
    /// The job touches each entry exactly once (add, delete), so it cannot
    /// run for a given time
    const ONCE_PER_ENTRY: bool = false;

    fn new(tid: usize, args: &Self::Args) -> Self;
    fn args(&self) -> &Self::Args;
    fn base(&mut self) -> &mut BaseJob;
    async fn prepare(&mut self) -> bool;
    async fn request(&mut self) -> bool;

    async fn connect(&mut self) -> bool {
        let url = self.args().common().url.clone();
        self.base().connect(&url).await
    }

    async fn finish(&mut self) {
        self.base().unbind().await;
    }

    async fn run(&mut self) -> TaskResult {
        let num_requests = self.base().num_requests;
        let time_limit = self.base().time_limit;

        let start_time = Instant::now();

        loop {
            let done = match time_limit {
                Some(limit) => start_time.elapsed() >= limit,
                None => self.base().count >= num_requests,
            };
            if done {
                break;
            }
            if self.request().await {
                self.base().success += 1;
            }
            self.base().count += 1;
        }

        let end_time = Instant::now();

        self.finish().await;
        self.base().to_result(start_time, end_time)
    }
}

/// Run benchmark with the given job type
///
/// The measurement starts only after every task has connected and finished
/// its preparation (usually a bind).  If any of them fails, nothing is
/// measured and the number of failed tasks is returned as the error.
pub async fn run_benchmark<J: Job>(args: &J::Args) -> Result<Vec<TaskResult>, usize> {
    let common = args.common();
    let c = common.concurrency;
    let n = common.number;
    let time_limit = common.time.map(Duration::from_secs_f64);
    let timeout = (common.timeout > 0.0).then(|| Duration::from_secs_f64(common.timeout));
    let (tx, mut rx) = mpsc::channel(c);
    let (ready_tx, mut ready_rx) = mpsc::channel(c);
    let (start_tx, start_rx) = watch::channel(false);
    let args = Arc::new(args.clone());

    // Each thread runs its tasks, and the connections they drive, on a
    // runtime of its own.  A request and its response are then handled on
    // the same thread: tokio's multi-threaded scheduler would wake the task
    // and the connection on different threads, which doubles the CPU lb
    // spends per request and adds to the latency it measures.
    let nthreads = thread_count(common);
    type Task = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
    let mut shards: Vec<Vec<Task>> = (0..nthreads).map(|_| Vec::new()).collect();

    for i in 0..c {
        let tx = tx.clone();
        let ready_tx = ready_tx.clone();
        let mut start_rx = start_rx.clone();
        let args = args.clone();

        // The entries cn=0 .. cn=N-1 are divided evenly between the tasks.
        // A task sends one request per entry of its range, or walks the
        // range again and again until the time limit.  With fewer entries
        // than tasks, the tasks left without a range of their own share the
        // whole range.
        let (mut start, mut end) = split_range(n, c, i);
        let num_requests = end - start;
        if start == end {
            (start, end) = (0, n);
        }

        shards[i % nthreads].push(Box::pin(async move {
            let mut job = J::new(i, &args);
            job.base().set_index_range(start, end);
            job.base().num_requests = num_requests;
            job.base().time_limit = time_limit;
            job.base().timeout = timeout;

            let ready = job.connect().await && job.prepare().await;
            let _ = ready_tx.send(ready).await;
            drop(ready_tx);
            if !ready {
                return;
            }

            // Wait until all tasks are ready.  The sender is dropped without
            // a signal when another task failed.
            if start_rx.changed().await.is_err() {
                return;
            }

            let result = job.run().await;
            let _ = tx.send(result).await;
        }));
    }

    for (t, tasks) in shards.into_iter().enumerate() {
        std::thread::Builder::new()
            .name(format!("lb-{}", t))
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("Failed to create the runtime")
                    .block_on(async move {
                        let handles: Vec<_> = tasks.into_iter().map(tokio::spawn).collect();
                        for handle in handles {
                            let _ = handle.await;
                        }
                    });
            })
            .expect("Failed to start a thread");
    }

    drop(tx);
    drop(ready_tx);

    // Every task reports exactly once.  Do not wait for the channel to
    // close: the tasks that are ready keep their sender until they start.
    let mut failed = 0;
    for _ in 0..c {
        if ready_rx.recv().await != Some(true) {
            failed += 1;
        }
    }
    if failed > 0 {
        return Err(failed);
    }
    let _ = start_tx.send(true);

    let mut results = Vec::new();
    while let Some(result) = rx.recv().await {
        results.push(result);
    }
    Ok(results)
}

/// Run benchmark and print report
pub async fn run_job<J: Job>(args: &J::Args, verbose: u8) {
    let common = args.common().clone();

    if common.concurrency == 0 {
        eprintln!("lb: --concurrency must be at least 1");
        std::process::exit(2);
    }
    if common.threads == Some(0) {
        eprintln!("lb: --threads must be at least 1");
        std::process::exit(2);
    }
    if let Some(t) = common.time {
        if !t.is_finite() || t <= 0.0 {
            eprintln!("lb: --time must be greater than 0");
            std::process::exit(2);
        }
    }
    if !common.timeout.is_finite() || common.timeout < 0.0 {
        eprintln!("lb: --timeout must be 0 or greater");
        std::process::exit(2);
    }
    if J::ONCE_PER_ENTRY && common.time.is_some() {
        eprintln!("lb: --time cannot be used with {}", J::NAME);
        std::process::exit(2);
    }
    if common.number == 0 {
        eprintln!("lb: --number must be at least 1");
        std::process::exit(2);
    }

    let results = match run_benchmark::<J>(args).await {
        Ok(results) => results,
        Err(failed) => {
            eprintln!(
                "lb: {} of {} tasks failed to connect or bind, nothing was measured",
                failed, common.concurrency
            );
            std::process::exit(1);
        }
    };
    if results.is_empty() {
        eprintln!("No results received");
        std::process::exit(1);
    }

    let report = Report::new(J::NAME, &common, &results);
    if common.json {
        report.print_json();
    } else {
        report.print_text(verbose > 0);
    }

    if report.failed_request() > 0 {
        std::process::exit(1);
    }
}

/// Percentiles shown in the report
const PERCENTILES: [f64; 6] = [50.0, 75.0, 90.0, 95.0, 99.0, 99.9];

/// Aggregated results of all tasks
pub struct Report {
    operation: &'static str,
    concurrency: usize,
    threads: usize,
    entries: usize,
    time_limit: Option<f64>,
    total_request: usize,
    success_request: usize,
    taken_time: f64,
    histogram: Histogram,
    /// Number of failed requests by reason
    errors: BTreeMap<String, usize>,
}

impl Report {
    pub fn new(operation: &'static str, common: &CommonArgs, results: &[TaskResult]) -> Self {
        // Find first start time and last end time
        let first_time = results.iter().map(|r| r.start_time).min().unwrap();
        let last_time = results.iter().map(|r| r.end_time).max().unwrap();
        let mut errors = BTreeMap::new();
        for result in results {
            for (reason, count) in &result.errors {
                *errors.entry(reason.clone()).or_insert(0) += count;
            }
        }

        Report {
            operation,
            concurrency: common.concurrency,
            threads: thread_count(common),
            entries: common.number,
            time_limit: common.time,
            total_request: results.iter().map(|r| r.count).sum(),
            success_request: results.iter().map(|r| r.success).sum(),
            taken_time: last_time.duration_since(first_time).as_secs_f64(),
            histogram: merge_histograms(results),
            errors,
        }
    }

    /// Number of requests that failed
    pub fn failed_request(&self) -> usize {
        self.total_request - self.success_request
    }

    fn requests_per_sec(&self) -> f64 {
        if self.taken_time > 0.0 {
            self.total_request as f64 / self.taken_time
        } else {
            0.0
        }
    }

    /// Mean time per request in ms, across all concurrent requests
    fn time_per_request_all(&self) -> f64 {
        if self.total_request > 0 {
            self.taken_time * 1000.0 / self.total_request as f64
        } else {
            0.0
        }
    }

    /// Latency in microseconds at the given percentile
    fn percentile(&self, p: f64) -> Option<u64> {
        match self.histogram.percentile(p) {
            Ok(Some(bucket)) => Some((bucket.start() + bucket.end()) / 2),
            _ => None,
        }
    }

    /// Upper bound in microseconds of the slowest request
    fn max_latency(&self) -> Option<u64> {
        self.histogram
            .iter()
            .filter(|bucket| bucket.count() > 0)
            .map(|bucket| bucket.end())
            .last()
    }

    pub fn print_text(&self, show_histogram: bool) {
        // Round down to two decimals, so that 100% is shown only when no
        // request failed
        let success_rate = if self.total_request > 0 {
            (self.success_request as f64 / self.total_request as f64 * 10000.0).floor() / 100.0
        } else {
            0.0
        };
        let tpr_all = self.time_per_request_all();

        println!();
        println!("=== Benchmark Results ===");
        println!("Concurrency Level: {}", self.concurrency);
        println!("Threads: {}", self.threads);
        println!("Total Requests: {}", self.total_request);
        println!("Success Requests: {}", self.success_request);
        println!("Success Rate: {:.2}%", success_rate);
        for (reason, count) in &self.errors {
            println!("Failed Requests ({}): {}", reason, count);
        }
        println!("Time taken for tests: {:.3} seconds", self.taken_time);
        println!(
            "Requests per second: {:.2} [#/sec] (mean)",
            self.requests_per_sec()
        );
        println!(
            "Time per request: {:.3} [ms] (mean)",
            tpr_all * self.concurrency as f64
        );
        println!(
            "Time per request: {:.3} [ms] (mean, across all concurrent requests)",
            tpr_all
        );

        if show_histogram {
            println!();
            println!("=== Latency Histogram ===");
            print_histogram_stats(&self.histogram);
        }
    }

    pub fn print_json(&self) {
        fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
            match v {
                Some(v) => v.to_string(),
                None => "null".to_string(),
            }
        }

        let mut latency: Vec<String> = PERCENTILES
            .iter()
            .map(|p| format!("\"p{}\":{}", p, opt(self.percentile(*p))))
            .collect();
        latency.push(format!("\"max\":{}", opt(self.max_latency())));
        // the reasons are made of [a-z0-9= ] only, nothing to escape
        let errors: Vec<String> = self
            .errors
            .iter()
            .map(|(reason, count)| format!("\"{}\":{}", reason, count))
            .collect();

        println!(
            concat!(
                "{{\"operation\":\"{}\",\"concurrency\":{},\"threads\":{},",
                "\"entries\":{},\"time_limit_sec\":{},",
                "\"requests\":{},\"success\":{},\"failed\":{},\"errors\":{{{}}},",
                "\"duration_sec\":{:.6},\"requests_per_sec\":{:.2},",
                "\"time_per_request_ms\":{:.6},\"latency_us\":{{{}}}}}"
            ),
            self.operation,
            self.concurrency,
            self.threads,
            self.entries,
            opt(self.time_limit),
            self.total_request,
            self.success_request,
            self.failed_request(),
            errors.join(","),
            self.taken_time,
            self.requests_per_sec(),
            self.time_per_request_all() * self.concurrency as f64,
            latency.join(",")
        );
    }
}

fn merge_histograms(results: &[TaskResult]) -> Histogram {
    let mut merged = Histogram::new(HISTOGRAM_GROUPING_POWER, HISTOGRAM_MAX_VALUE_POWER)
        .expect("Failed to create histogram");

    for result in results {
        if let Ok(worker_hist) = Histogram::from_buckets(
            HISTOGRAM_GROUPING_POWER,
            HISTOGRAM_MAX_VALUE_POWER,
            result.histogram_data.clone(),
        ) {
            if let Ok(new_merged) = merged.checked_add(&worker_hist) {
                merged = new_merged;
            }
        }
    }

    merged
}

fn print_histogram_stats(histogram: &Histogram) {
    let total: u64 = histogram.as_slice().iter().sum();
    println!("Total samples: {}", total);

    if total == 0 {
        println!("No latency data collected");
        return;
    }

    // Print percentiles
    println!();
    println!("Percentile Latencies:");
    for p in PERCENTILES {
        if let Ok(Some(bucket)) = histogram.percentile(p) {
            let mid = (bucket.start() + bucket.end()) / 2;
            let (val, unit) = format_latency(mid);
            println!("  p{:>5.1}: {:>8} {}", p, val, unit);
        }
    }

    println!();
    println!("Latency Distribution:");
    print_histogram_bars(histogram, total);
}

fn print_histogram_bars(histogram: &Histogram, total: u64) {
    const MAX_BAR_WIDTH: usize = 40;
    const MAX_ROWS: usize = 10;

    let mut buckets: Vec<(u64, u64, u64)> = Vec::new();
    for bucket in histogram.iter() {
        if bucket.count() > 0 {
            buckets.push((bucket.start(), bucket.end(), bucket.count()));
        }
    }

    if buckets.is_empty() {
        return;
    }

    let display_buckets: Vec<(u64, u64, u64)> = if buckets.len() > MAX_ROWS {
        let buckets_per_group = buckets.len().div_ceil(MAX_ROWS);
        buckets
            .chunks(buckets_per_group)
            .map(|chunk| {
                let start = chunk.first().unwrap().0;
                let end = chunk.last().unwrap().1;
                let count: u64 = chunk.iter().map(|(_, _, c)| c).sum();
                (start, end, count)
            })
            .collect()
    } else {
        buckets
    };

    let max_count = display_buckets
        .iter()
        .map(|(_, _, c)| *c)
        .max()
        .unwrap_or(1);

    for (start, end, count) in display_buckets {
        let percentage = count as f64 / total as f64 * 100.0;
        let bar_width = (count as f64 / max_count as f64 * MAX_BAR_WIDTH as f64) as usize;
        let bar: String = "#".repeat(bar_width);

        let (start_val, end_val, unit) = format_latency_range(start, end);

        if start_val == end_val {
            println!(
                "  {:>8} {:>2}: {:>6} ({:>5.1}%) {}",
                start_val, unit, count, percentage, bar
            );
        } else {
            println!(
                "  {:>8}-{:<8} {:>2}: {:>6} ({:>5.1}%) {}",
                start_val, end_val, unit, count, percentage, bar
            );
        }
    }
}

fn format_latency(us: u64) -> (String, &'static str) {
    if us >= 1_000_000 {
        (format!("{:.2}", us as f64 / 1_000_000.0), "s")
    } else if us >= 1_000 {
        (format!("{:.2}", us as f64 / 1_000.0), "ms")
    } else {
        (us.to_string(), "us")
    }
}

fn format_latency_range(start_us: u64, end_us: u64) -> (String, String, &'static str) {
    if end_us >= 1_000_000 {
        (
            format!("{:.2}", start_us as f64 / 1_000_000.0),
            format!("{:.2}", end_us as f64 / 1_000_000.0),
            "s",
        )
    } else if end_us >= 1_000 {
        (
            format!("{:.2}", start_us as f64 / 1_000.0),
            format!("{:.2}", end_us as f64 / 1_000.0),
            "ms",
        )
    } else {
        (start_us.to_string(), end_us.to_string(), "us")
    }
}
