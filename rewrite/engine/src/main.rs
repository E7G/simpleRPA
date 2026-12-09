#![cfg_attr(not(windows), forbid(unsafe_op_in_unsafe_fn))]

mod config;
mod daily;
mod legacy;
mod legacy_import;
mod legacy_input;
mod legacy_launch;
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
    /// Stop/resume dispatch across all workers sharing this database.
    Maintenance {
        action: MaintenanceAction,
    },
    /// Latest 100 durable queue transitions, newest first.
    History {
        job: Option<String>,
    },
    /// Close an ambiguous run after checking its effects; never replays it.
    Resolve {
        job: String,
        slot: String,
        #[arg(long)]
        outcome: ReviewOutcome,
    },
    StartWorker,
    /// Preview or atomically add an old .rpa.json or .scripts.json job.
    ImportLegacy(legacy_import::Options),
    /// Review the old standalone launch_commands.json; nothing is executed.
    LegacyCommands {
        file: PathBuf,
    },
    Verify {
        job: String,
    },
    /// Evaluate a legacy job on supplied offline frames; never sends input or launches programs.
    Rehearse {
        job: String,
        #[arg(long, value_name = "FILE")]
        frames: Vec<PathBuf>,
    },
    Preview {
        job: String,
        image: PathBuf,
    },
    Enqueue {
        job: String,
        #[arg(long, value_enum)]
        require_location: Option<Location>,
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
        #[arg(long, hide = true)]
        expected_config_revision: Option<String>,
        #[command(flatten)]
        worker: WorkerArgs,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum MaintenanceAction {
    Status,
    Pause,
    Resume,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ReviewOutcome {
    Done,
    Skipped,
}

#[derive(Args)]
struct WorkerArgs {
    #[arg(long, conflicts_with = "child_session")]
    isolated_worker: bool,
    #[arg(long, hide = true, requires = "parent_session")]
    child_session: Option<u32>,
    #[arg(long, hide = true, requires = "child_session")]
    parent_session: Option<u32>,
    #[arg(long, hide = true, requires_all = ["child_session", "parent_session"])]
    child_lease: Option<session::Lease>,
}

impl WorkerArgs {
    fn mode(self) -> Worker {
        match self.child_session.zip(self.parent_session) {
            Some((id, parent)) => Worker::Child(Child {
                id,
                parent,
                lease: self.child_lease,
            }),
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
    if let Commands::ImportLegacy(options) = cli.command {
        println!(
            "{}",
            serde_json::to_string(&legacy_import::run(&cli.config, options)?)?
        );
        return Ok(());
    }
    if let Commands::LegacyCommands { file } = cli.command {
        println!("{}", legacy_import::list_commands(&file)?);
        return Ok(());
    }
    if let Commands::Execute {
        job,
        worker,
        expected_config_revision,
    } = cli.command
    {
        let config = match config::Config::load(&cli.config) {
            Ok(c) => c,
            Err(error) if expected_config_revision.is_some() => {
                println!("任务配置暂不可用：{error:#}");
                std::process::exit(75);
            }
            Err(error) => return Err(error),
        };
        if expected_config_revision
            .as_deref()
            .is_some_and(|rev| rev != config.revision)
        {
            println!("任务配置在派发前变更，未执行任何动作");
            std::process::exit(75);
        }
        if let Err((code, error)) = scheduler::execute(&config, &job, worker.mode()) {
            println!("{error:#}");
            std::process::exit(code);
        }
        return Ok(());
    }
    let config = config::Config::load(&cli.config)?;
    if let Commands::Verify { job } = cli.command {
        return scheduler::verify(&config, &job);
    }
    if let Commands::Rehearse { job, frames } = cli.command {
        let config::Action::Legacy {
            script, imported, ..
        } = &config.job(&job)?.action
        else {
            anyhow::bail!("rehearse 仅用于旧版脚本；视觉任务请用 preview");
        };
        let result = legacy::Plan::load_for_job(script, imported.as_ref())?.rehearse(&frames)?;
        println!(
            "{}",
            serde_json::json!({"mode":"offline_rehearsal","input_sent":false,"trace":result})
        );
        return Ok(());
    }
    if let Commands::Preview { job, image } = cli.command {
        println!(
            "{}",
            serde_json::to_string(&scheduler::preview(&config, &job, &image)?)?
        );
        return Ok(());
    }
    if let Commands::Session {
        command: session::Command::Preflight,
        prompt,
    } = cli.command
    {
        ensure!(!prompt, "仅连接命令支持凭据提示");
        println!("{}", scheduler::Db::child_preflight(&config)?);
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
            session::manage(
                config.child_session.as_ref(),
                &cli.config,
                &config.database,
                command,
                prompt,
            )?;
        }
        Commands::Status => println!("{}", scheduler::Db::status(&db, &config)?),
        Commands::Maintenance { action } => {
            println!(
                "{}",
                db.maintenance(match action {
                    MaintenanceAction::Status => None,
                    MaintenanceAction::Pause => Some(true),
                    MaintenanceAction::Resume => Some(false),
                })?
            );
        }
        Commands::History { job } => println!("{}", db.history(job.as_deref())?),
        Commands::Resolve { job, slot, outcome } => {
            db.resolve(&job, &slot, matches!(outcome, ReviewOutcome::Done))?
        }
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
        Commands::Enqueue {
            job,
            require_location,
        } => db.manual_at(config.job(&job)?, require_location)?,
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
