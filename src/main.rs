use clap::{Parser, Subcommand};

mod add;
mod base;
mod bind;
mod delete;
mod lb;
mod modify;
mod passmod;
mod search;
mod test;

use lb::run_job;

#[cfg(target_os = "linux")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Debug, Parser)]
#[command(version, about = "LDAP Benchmarking Tool")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
    /// Show the latency percentiles and histogram
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(about = "LDAP BIND Benchmarking")]
    Bind(bind::BindArgs),
    #[command(about = "LDAP ADD Benchmarking")]
    Add(add::AddArgs),
    #[command(about = "LDAP SEARCH Benchmarking")]
    Search(search::SearchArgs),
    #[command(about = "LDAP MODIFY Benchmarking")]
    Modify(modify::ModifyArgs),
    #[command(about = "LDAP DELETE Benchmarking")]
    Delete(delete::DeleteArgs),
    #[command(about = "LDAP Password Modify Extended Operation Benchmarking")]
    Passmod(passmod::PassmodArgs),
    #[command(about = "Dummy benchmark for testing")]
    Test(test::TestArgs),
    #[command(about = "Setup base entry")]
    Base(base::BaseArgs),
}

/// Die quietly when the reader of our output goes away (`lb ... | head`).
/// Rust ignores SIGPIPE by default, which turns that into a panic in
/// `println!`.
#[cfg(unix)]
fn reset_sigpipe() {
    // SAFETY: called once at startup, before any other thread exists
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() {
    reset_sigpipe();
    // The connections run on threads of their own (see lb::run_benchmark);
    // this one only starts them and collects the results.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to create the runtime")
        .block_on(run());
}

async fn run() {
    let cli = Cli::parse();
    match cli.command {
        Commands::Bind(args) => {
            run_job::<bind::BindJob>(&args, cli.verbose).await;
        }
        Commands::Add(args) => {
            run_job::<add::AddJob>(&args, cli.verbose).await;
        }
        Commands::Search(args) => {
            run_job::<search::SearchJob>(&args, cli.verbose).await;
        }
        Commands::Modify(args) => {
            run_job::<modify::ModifyJob>(&args, cli.verbose).await;
        }
        Commands::Delete(args) => {
            run_job::<delete::DeleteJob>(&args, cli.verbose).await;
        }
        Commands::Passmod(args) => {
            run_job::<passmod::PassmodJob>(&args, cli.verbose).await;
        }
        Commands::Test(args) => {
            run_job::<test::TestJob>(&args, cli.verbose).await;
        }
        Commands::Base(args) => {
            base::run(&args).await;
        }
    }
}
