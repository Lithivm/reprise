//! reprise CLI 入口：argv → config → 解析 → 分发 → 语义化退出码。
//!
//! 退出码契约（agent 友好）：
//! - 0：成功；
//! - 1：动作失败（下载/会话/校验错误；批量模式有失败项也是 1）；
//! - 2：配置错误 / CLI 用法错误（与 argparse/hiro 一致）。
//!
//! stdout 只承载结果（`--json` 或人类可读摘要）；日志/进度/错误走 stderr。

use clap::Parser;
use reprise_cli::cli::{Cli, Command};
use reprise_cli::config;
use reprise_cli::output::exit_codes;
use reprise_net::log::get_logger;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = run(argv);
    std::process::exit(code);
}

fn run(argv: Vec<String>) -> i32 {
    // 预扫描 --config（hiro main：config 错误 → 退出码 2）
    let config_path = match config::extract_config_flag(&argv) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("error: {error}");
            return exit_codes::CONFIG;
        }
    };
    let config = match config::load_config(config_path.as_deref()) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("error: {error}");
            return exit_codes::CONFIG;
        }
    };

    let cli = match Cli::try_parse_from(
        std::iter::once("reprise".to_owned()).chain(argv.iter().cloned()),
    ) {
        Ok(cli) => cli,
        Err(error) => {
            use clap::error::ErrorKind;
            match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    print!("{error}");
                    return exit_codes::OK;
                }
                // 用法错误 → 2（argparse 兼容）
                _ => {
                    eprint!("{error}");
                    return exit_codes::CONFIG;
                }
            }
        }
    };

    // 日志级别（stderr）：-v → DEBUG；-q → 仅错误；config 全局段也可设 verbose/quiet
    let globals = config.values_for(&[]);
    let verbose = cli.verbose
        || globals.get("verbose").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let quiet = cli.quiet
        || globals.get("quiet").and_then(serde_json::Value::as_bool).unwrap_or(false);
    reprise_net::log::setup_logging(verbose, quiet);
    if let Some(path) = config.path.as_deref() {
        get_logger("cli").debug(&format!("loaded config from {}", path.display()));
    }

    let result = match &cli.command {
        Command::Run(args) => {
            reprise_cli::commands::run::execute(args, &config, cli.json, quiet)
        }
        Command::Session(args) => match &args.command {
            reprise_cli::cli::SessionCommand::Show(a) => {
                reprise_cli::commands::session::show(a)
            }
            reprise_cli::cli::SessionCommand::Check(a) => {
                reprise_cli::commands::session::check(a)
            }
        },
        Command::Classic(args) => match &args.command {
            reprise_cli::cli::ClassicCommand::Derive(a) => {
                reprise_cli::commands::classic::derive(a, cli.json, quiet)
            }
            reprise_cli::cli::ClassicCommand::Decrypt(a) => {
                reprise_cli::commands::classic::decrypt(a, cli.json, quiet)
            }
            reprise_cli::cli::ClassicCommand::MediaD80(a) => {
                reprise_cli::commands::classic::media_d80(a, cli.json, quiet)
            }
        },
        Command::RepairAlac(args) => {
            reprise_cli::commands::repair_alac::execute(args, cli.json, quiet)
        }
        Command::Decrypt(args) => {
            reprise_cli::commands::decrypt::execute(args, cli.json, quiet)
        }
        Command::Login(args) => reprise_cli::commands::login::execute(args, cli.json, quiet),
        Command::Device(args) => match &args.command {
            reprise_cli::cli::DeviceCommand::List(a) => {
                reprise_cli::commands::device::list(a)
            }
            reprise_cli::cli::DeviceCommand::Show(a) => {
                reprise_cli::commands::device::show(a)
            }
            reprise_cli::cli::DeviceCommand::Remove(a) => {
                reprise_cli::commands::device::remove(a, cli.json, quiet)
            }
            reprise_cli::cli::DeviceCommand::Verify(a) => {
                reprise_cli::commands::device::verify(a)
            }
            reprise_cli::cli::DeviceCommand::Export(a) => {
                reprise_cli::commands::device::export(a)
            }
            reprise_cli::cli::DeviceCommand::Import(a) => {
                reprise_cli::commands::device::import(a, cli.json, quiet)
            }
            reprise_cli::cli::DeviceCommand::Slots(a) => {
                reprise_cli::commands::device::slots(a)
            }
            reprise_cli::cli::DeviceCommand::Unbind(a) => {
                reprise_cli::commands::device::unbind(a, cli.json, quiet)
            }
            other => {
                eprintln!(
                    "error: `device {}` is not implemented yet (see TODO.md stage plan)",
                    device_command_name(other)
                );
                Ok(exit_codes::ACTION_FAILED)
            }
        },
        Command::Doctor(args) => reprise_cli::commands::doctor::doctor(args),
        Command::Qobuz(args) => {
            reprise_cli::commands::qobuz::execute(args, &config, cli.json, quiet)
        }
        Command::Netease(args) => {
            reprise_cli::commands::netease::execute(args, &config, cli.json, quiet)
        }
        Command::Search(args) => {
            reprise_cli::commands::search::execute(args, &config, cli.json, quiet)
        }
        Command::Verify(args) => {
            reprise_cli::commands::verify::execute(args, &config, cli.json, quiet)
        }
    };
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            exit_codes::ACTION_FAILED
        }
    }
}

fn device_command_name(command: &reprise_cli::cli::DeviceCommand) -> &'static str {
    match command {
        reprise_cli::cli::DeviceCommand::New(_) => "new",
        reprise_cli::cli::DeviceCommand::Import(_) => "import",
        reprise_cli::cli::DeviceCommand::List(_) => "list",
        reprise_cli::cli::DeviceCommand::Show(_) => "show",
        reprise_cli::cli::DeviceCommand::Verify(_) => "verify",
        reprise_cli::cli::DeviceCommand::Export(_) => "export",
        reprise_cli::cli::DeviceCommand::Remove(_) => "remove",
        reprise_cli::cli::DeviceCommand::Slots(_) => "slots",
        reprise_cli::cli::DeviceCommand::Unbind(_) => "unbind",
    }
}