#![cfg_attr(not(windows), forbid(unsafe_op_in_unsafe_fn))]

mod config;
mod legacy;
mod process;
mod scheduler;
mod session;
mod target;
mod vision;
mod visual;

use anyhow::{ensure, Result};
use clap::{Args, Parser, Subcommand};
use session::{Child, Location, Worker};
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
    Location {
        job: String,
        location: Location,
    },
    Session {
        command: session::Command,
        #[arg(long)]
        prompt: bool,
    },
    Status,
    StartWorker,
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
        #[command(flatten)]
        worker: WorkerArgs,
        #[arg(long)]
        once: bool,
    },
    #[command(hide = true)]
    Execute {
        job: String,
        #[command(flatten)]
        worker: WorkerArgs,
    },
}

#[derive(Args)]
struct WorkerArgs {
    #[arg(long, conflicts_with = "child_session")]
    isolated_worker: bool,
    #[arg(long, hide = true, requires = "parent_session")]
    child_session: Option<u32>,
    #[arg(long, hide = true, requires = "child_session")]
    parent_session: Option<u32>,
}

impl WorkerArgs {
    fn mode(self) -> Worker {
        match self.child_session.zip(self.parent_session) {
            Some((id, parent)) => Worker::Child(Child { id, parent }),
            None => Worker::Host {
                isolated: self.isolated_worker,
            },
        }
    }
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
    if let Commands::Execute { job, worker } = cli.command {
        if let Err((code, error)) = scheduler::execute(&config, &job, worker.mode()) {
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
        Commands::Location { job, location } => {
            if location == Location::ChildSession {
                ensure!(
                    config.child_session.is_some(),
                    "请先配置 Windows 子会话控制器"
                );
            }
            db.set_location(config.job(&job)?, location)?;
        }
        Commands::Session { command, prompt } => {
            ensure!(
                !prompt || matches!(command, session::Command::Connect),
                "仅连接命令支持凭据提示"
            );
            if matches!(command, session::Command::Disconnect) {
                ensure!(!db.child_busy()?, "子会话正在执行任务，请等待任务结束");
            }
            session::manage(
                config.child_session.as_ref(),
                &cli.config,
                &config.database,
                command,
                prompt,
            )?;
        }
        Commands::Status => println!("{}", scheduler::Db::status(&db, &config)?),
        Commands::StartWorker => {
            let mut worker = std::process::Command::new(std::env::current_exe()?);
            worker
                .arg("--config")
                .arg(cli.config.canonicalize()?)
                .arg("serve")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                worker.creation_flags(0x08000000);
            }
            worker.spawn()?;
        }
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
        Commands::Serve { worker, once } => {
            scheduler::serve(&config, &db, &cli.config, worker.mode(), once)?
        }
        _ => unreachable!(),
    }
    Ok(())
}
