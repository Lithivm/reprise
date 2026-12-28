//! `reprise schema`：从 clap 命令树直接导出机器可读的 schema，避免手写文档漂移。

use clap::{Arg, ArgAction, Command, CommandFactory};
use serde::Serialize;
use serde_json::json;

use crate::cli::Cli;
use crate::output::{emit_action_output, exit_codes};

#[derive(Serialize)]
struct ArgSchema {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    long: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    short: Option<String>,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    possible_values: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    default_values: Vec<String>,
    required: bool,
    global: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<String>,
}

#[derive(Serialize)]
struct CommandSchema {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    about: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<ArgSchema>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    subcommands: Vec<CommandSchema>,
}

fn arg_schema(arg: &Arg) -> ArgSchema {
    let action = match arg.get_action() {
        ArgAction::SetTrue => "set_true",
        ArgAction::SetFalse => "set_false",
        ArgAction::Set => "set",
        ArgAction::Append => "append",
        ArgAction::Count => "count",
        ArgAction::Help => "help",
        ArgAction::HelpShort => "help_short",
        ArgAction::HelpLong => "help_long",
        ArgAction::Version => "version",
        _ => "other",
    };
    ArgSchema {
        name: arg.get_id().as_str().to_owned(),
        long: arg.get_long().map(str::to_owned),
        short: arg.get_short().map(|c| c.to_string()),
        action,
        value_name: arg
            .get_value_names()
            .and_then(|names| names.first())
            .map(|name| name.to_string()),
        possible_values: matches!(arg.get_action(), ArgAction::Set)
            .then(|| {
                arg.get_possible_values()
                    .iter()
                    .map(|pv| pv.get_name().to_owned())
                    .collect()
            })
            .unwrap_or_default(),
        default_values: arg
            .get_default_values()
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect(),
        required: arg.is_required_set(),
        global: arg.is_global_set(),
        help: arg.get_help().map(|s| s.to_string()),
    }
}

fn walk(cmd: &Command) -> CommandSchema {
    CommandSchema {
        name: cmd.get_name().to_owned(),
        about: cmd.get_about().map(|s| s.to_string()),
        args: cmd.get_arguments().map(arg_schema).collect(),
        subcommands: cmd.get_subcommands().map(walk).collect(),
    }
}

pub fn execute(json: bool, quiet: bool) -> i32 {
    let root = Cli::command();
    let tree = walk(&root);
    let payload = json!({
        "schema_version": 1,
        "name": tree.name,
        "version": root.get_version(),
        "about": tree.about,
        "exit_codes": {
            "ok": exit_codes::OK,
            "action_failed": exit_codes::ACTION_FAILED,
            "config_or_usage": exit_codes::CONFIG,
        },
        "output_contract": {
            "stdout": "single result JSON with --json, else human summary",
            "stderr": "logs, progress, human-readable error diagnostics",
            "json_error": {"ok": false, "error": {"code": "...", "message": "...", "hint": null}, "exit_code": 1},
            "partial_failure": {"ok": false, "errors": [{"subject": "...", "message": "..."}]},
        },
        "global_options": tree.args,
        "commands": tree.subcommands,
    });
    emit_action_output(json, quiet, &payload, "reprise command schema (use --json)");
    exit_codes::OK
}
