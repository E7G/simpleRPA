#![cfg_attr(not(windows), forbid(unsafe_op_in_unsafe_fn))]

mod config;
mod legacy;
mod process;
mod scheduler;
mod target;
mod vision;
mod visual;

use anyhow::{ensure, Result};
use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[arg(long)]
    config: PathBuf,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Status,
    Verify {
        job: String,
    },
    Preview {
        job: String,
        image: PathBuf,
    },
    Enqueue {
        job: String,
    },
    Schedule {
        job: String,
        #[arg(long, requires = "timezone", conflicts_with = "off")]
        time: Option<String>,
        #[arg(long, requires = "time")]
        timezone: Option<chrono_tz::Tz>,
        #[arg(long)]
        off: bool,
    },
    Serve {
        #[arg(long)]
        isolated_worker: bool,
        #[arg(long)]
        once: bool,
    },
    #[command(hide = true)]
    Execute {
        job: String,
        #[arg(long)]
        isolated_worker: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let config = config::Config::load(&cli.config)?;
    if let Commands::Execute {
        job,
        isolated_worker,
    } = cli.command
    {
        if let Err((code, error)) = scheduler::execute(&config, &job, isolated_worker) {
            println!("{error:#}");
            std::process::exit(code);
        }
        return Ok(());
    }
    if let Commands::Verify { job } = cli.command {
        return scheduler::verify(&config, &job);
    }
    if let Commands::Preview { job, image } = cli.command {
        println!(
            "{}",
            serde_json::to_string(&scheduler::preview(&config, &job, &image)?)?
        );
        return Ok(());
    }
    let db = scheduler::Db::open(&config.database)?;
    match cli.command {
        Commands::Status => println!("{}", scheduler::Db::status(&db, &config)?),
        Commands::Enqueue { job } => db.manual(config.job(&job)?)?,
        Commands::Schedule {
            job,
            time,
            timezone,
            off,
        } => {
            ensure!(
                off || time.is_some(),
                "请选择 --off 或同时设置 --time 和 --timezone"
            );
            let spec = time
                .zip(timezone)
                .map(|(time, timezone)| -> Result<_> {
                    let time = chrono::NaiveTime::parse_from_str(&time, "%H:%M")?;
                    Ok(config::Schedule { time, timezone })
                })
                .transpose()?;
            db.set_schedule(config.job(&job)?, spec)?;
        }
        Commands::Serve {
            isolated_worker,
            once,
        } => scheduler::serve(&config, &db, &cli.config, isolated_worker, once)?,
        _ => unreachable!(),
    }
    Ok(())
}
