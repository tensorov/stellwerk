//! Shell completion output generated from the live clap command tree.
//!
//! Completions are a deterministic projection of `Cli::command()`: adding or
//! renaming a subcommand or flag updates the scripts without a second registry.

use clap::{Command, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

/// Render a completion script for `shell` from the built clap command.
pub fn render(command: &Command, shell: CompletionShell) -> String {
    let bin = command.get_name();
    match shell {
        CompletionShell::Bash => bash(command, bin),
        CompletionShell::Zsh => zsh(command, bin),
        CompletionShell::Fish => fish(command, bin),
        CompletionShell::Powershell => powershell(command, bin),
    }
}

fn subcommands(command: &Command) -> Vec<&Command> {
    command
        .get_subcommands()
        .filter(|subcommand| !subcommand.is_hide_set())
        .collect()
}

fn option_words(command: &Command) -> Vec<String> {
    let mut words = Vec::new();
    for arg in command.get_arguments() {
        if arg.is_hide_set() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            let word = format!("--{long}");
            if !words.contains(&word) {
                words.push(word);
            }
        }
        if let Some(short) = arg.get_short() {
            let word = format!("-{short}");
            if !words.contains(&word) {
                words.push(word);
            }
        }
    }
    words
}

fn bash(command: &Command, bin: &str) -> String {
    let commands = subcommands(command)
        .iter()
        .map(|subcommand| subcommand.get_name())
        .collect::<Vec<_>>();
    let global_options = option_words(command);
    let mut words = commands
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    words.extend(global_options);
    words.sort();
    words.dedup();
    let mut output = format!(
        "_stellwerk() {{\n    local cur prev\n    COMPREPLY=()\n    cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n    prev=\"${{COMP_WORDS[COMP_CWORD-1]}}\"\n    if [[ $COMP_CWORD -eq 1 ]]; then\n        COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") )\n        return 0\n    fi\n    case \"${{COMP_WORDS[1]}}\" in\n",
        words.join(" ")
    );
    for subcommand in subcommands(command) {
        let options = option_words(subcommand);
        if !options.is_empty() {
            output.push_str(&format!(
                "        {}) COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") ) ;;\n",
                subcommand.get_name(),
                options.join(" ")
            ));
        }
    }
    output.push_str(&format!(
        "        *) COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") ) ;;\n    esac\n}}\ncomplete -F _stellwerk {bin}\n",
        option_words(command).join(" ")
    ));
    output
}

fn zsh_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\'', "'\\''")
        .replace(':', "\\:")
        .replace('\n', " ")
}

fn zsh(command: &Command, bin: &str) -> String {
    let function = format!("_{bin}");
    let mut output =
        format!("#compdef {bin}\n\n{function}() {{\n    local -a commands\n    commands=(\n");
    for subcommand in subcommands(command) {
        let help = zsh_escape(
            &subcommand
                .get_about()
                .map(ToString::to_string)
                .unwrap_or_default(),
        );
        output.push_str(&format!("        '{}:{help}'\n", subcommand.get_name()));
    }
    output.push_str("    )\n\n    _arguments -C \\\n");
    for option in option_words(command) {
        output.push_str(&format!("        '{option}' \\\n"));
    }
    output.push_str("        '1:command:->command' \\\n        '*::arg:->args'\n\n");
    output.push_str("    case \"$state\" in\n        command)\n            _describe 'command' commands\n            ;;\n        args)\n            case \"${words[2]}\" in\n");
    for subcommand in subcommands(command) {
        let options = option_words(subcommand);
        if options.is_empty() {
            continue;
        }
        output.push_str(&format!(
            "                {})\n                    _arguments \\\n",
            subcommand.get_name()
        ));
        for (index, option) in options.iter().enumerate() {
            let continuation = if index + 1 == options.len() {
                ""
            } else {
                " \\"
            };
            output.push_str(&format!(
                "                        '{option}'{continuation}\n"
            ));
        }
        output.push_str("                    ;;\n");
    }
    output.push_str(&format!(
        "            esac\n            ;;\n    esac\n}}\n\ncompdef {function} {bin}\n"
    ));
    output
}

fn fish_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', " ")
}

fn fish(command: &Command, bin: &str) -> String {
    let mut output = String::new();
    for subcommand in subcommands(command) {
        let help = fish_escape(
            &subcommand
                .get_about()
                .map(ToString::to_string)
                .unwrap_or_default(),
        );
        output.push_str(&format!(
            "complete -c {bin} -f -n '__fish_use_subcommand' -a '{}' -d '{help}'\n",
            subcommand.get_name()
        ));
    }
    for arg in command.get_arguments() {
        if arg.is_hide_set() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            output.push_str(&format!(
                "complete -c {bin} -n '__fish_use_subcommand' -l {long}\n"
            ));
        }
        if let Some(short) = arg.get_short() {
            output.push_str(&format!(
                "complete -c {bin} -n '__fish_use_subcommand' -s {short}\n"
            ));
        }
    }
    for subcommand in subcommands(command) {
        for arg in subcommand.get_arguments() {
            if arg.is_hide_set() {
                continue;
            }
            if let Some(long) = arg.get_long() {
                output.push_str(&format!(
                    "complete -c {bin} -n '__fish_seen_subcommand_from {}' -l {long}\n",
                    subcommand.get_name()
                ));
            }
            if let Some(short) = arg.get_short() {
                output.push_str(&format!(
                    "complete -c {bin} -n '__fish_seen_subcommand_from {}' -s {short}\n",
                    subcommand.get_name()
                ));
            }
        }
    }
    output
}

fn powershell(command: &Command, bin: &str) -> String {
    let mut candidates = subcommands(command)
        .iter()
        .map(|subcommand| format!("'{}'", subcommand.get_name()))
        .collect::<Vec<_>>();
    candidates.extend(option_words(command));
    format!(
        "Register-ArgumentCompleter -Native -CommandName {bin} -ScriptBlock {{\n    param($wordToComplete, $commandAst, $cursorPosition)\n    @({}) | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{\n        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)\n    }}\n}}\n",
        candidates.join(", ")
    )
}
