//! Read-only policy inspection commands: validate, explain, and simulate.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use stellwerk_core::contract::{PolicyLevel, RiskClass};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_task::runner::PolicyManifest;

#[derive(Debug, Clone, Subcommand)]
pub enum PolicyCommands {
    /// Validate a policy manifest
    Check {
        /// Policy manifest to read (default: STELLWERK_POLICY or the embedded policy)
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Show one policy rule by its stable rule id
    Explain {
        /// Rule identifier from the policy manifest
        rule_id: String,
        /// Policy manifest to read (default: STELLWERK_POLICY or the embedded policy)
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Simulate which policy rule is selected for a risk class and caller level
    Simulate {
        /// Risk class: R0..R5 or unclassified
        #[arg(long)]
        risk: String,
        /// Caller level: L0Local..L5Owner (or L0..L5)
        #[arg(long)]
        caller: String,
        /// Policy manifest to read (default: STELLWERK_POLICY or the embedded policy)
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

pub fn run(command: &PolicyCommands) -> Result<(), String> {
    match command {
        PolicyCommands::Check { file } => check(file.as_deref()),
        PolicyCommands::Explain { rule_id, file } => explain(rule_id, file.as_deref()),
        PolicyCommands::Simulate { risk, caller, file } => simulate(risk, caller, file.as_deref()),
    }
}

fn check(file: Option<&Path>) -> Result<(), String> {
    let manifest = load_manifest(file)?;
    println!(
        "ok policy_id={} version={} digest={} rules={}",
        manifest.policy_id,
        manifest.version,
        manifest.digest,
        manifest.rules.len()
    );
    Ok(())
}

fn explain(rule_id: &str, file: Option<&Path>) -> Result<(), String> {
    let manifest = load_manifest(file)?;
    let rule = manifest.resolve_id(rule_id).ok_or_else(|| {
        format!(
            "no policy rule `{rule_id}` in policy `{}` version {}",
            manifest.policy_id, manifest.version
        )
    })?;
    println!(
        "policy_id={} version={} digest={}",
        manifest.policy_id, manifest.version, manifest.digest
    );
    println!(
        "rule_id={} reason_code={} risk={} priority={} min_caller={} verdict={}",
        rule.rule_id,
        rule.reason_code,
        rule.risk_label(),
        rule.priority,
        level_label(rule.min_caller),
        rule.outcome.label()
    );
    Ok(())
}

fn simulate(risk: &str, caller: &str, file: Option<&Path>) -> Result<(), String> {
    let tool_risk = parse_risk(risk)?;
    let caller = parse_caller(caller)?;
    let manifest = load_manifest(file)?;
    let rule = manifest
        .resolve_for(tool_risk, caller)
        .map_err(|err| format!("simulate rejected: {err}"))?;
    println!(
        "policy_id={} version={} digest={} risk={} caller={}",
        manifest.policy_id,
        manifest.version,
        manifest.digest,
        tool_risk_label(tool_risk),
        level_label(caller)
    );
    println!(
        "rule_id={} reason_code={} rule_risk={} priority={} min_caller={} verdict={}",
        rule.rule_id,
        rule.reason_code,
        rule.risk_label(),
        rule.priority,
        level_label(rule.min_caller),
        rule.outcome.label()
    );
    Ok(())
}

fn load_manifest(file: Option<&Path>) -> Result<PolicyManifest, String> {
    if let Some(path) = file {
        return load_path(path);
    }
    match std::env::var("STELLWERK_POLICY") {
        Ok(path) if !path.trim().is_empty() => load_path(Path::new(&path)),
        _ => PolicyManifest::embedded()
            .cloned()
            .map_err(|err| err.to_string()),
    }
}

fn load_path(path: &Path) -> Result<PolicyManifest, String> {
    PolicyManifest::load(path).map_err(|err| format!("policy `{}`: {err}", path.display()))
}

fn parse_caller(raw: &str) -> Result<PolicyLevel, String> {
    match raw {
        "L0Local" | "L0" => Ok(PolicyLevel::L0Local),
        "L1SharedRead" | "L1" => Ok(PolicyLevel::L1SharedRead),
        "L2Contributor" | "L2" => Ok(PolicyLevel::L2Contributor),
        "L3Maintainer" | "L3" => Ok(PolicyLevel::L3Maintainer),
        "L4Admin" | "L4" => Ok(PolicyLevel::L4Admin),
        "L5Owner" | "L5" => Ok(PolicyLevel::L5Owner),
        other => Err(format!(
            "invalid caller level `{other}` (expected L0Local..L5Owner or L0..L5)"
        )),
    }
}

fn parse_risk(raw: &str) -> Result<ToolRisk, String> {
    match raw {
        "R0" => Ok(ToolRisk::Classified(RiskClass::R0)),
        "R1" => Ok(ToolRisk::Classified(RiskClass::R1)),
        "R2" => Ok(ToolRisk::Classified(RiskClass::R2)),
        "R3" => Ok(ToolRisk::Classified(RiskClass::R3)),
        "R4" => Ok(ToolRisk::Classified(RiskClass::R4)),
        "R5" => Ok(ToolRisk::Classified(RiskClass::R5)),
        "unclassified" => Ok(ToolRisk::Unclassified),
        other => Err(format!(
            "invalid risk class `{other}` (expected R0..R5 or unclassified)"
        )),
    }
}

fn tool_risk_label(risk: ToolRisk) -> &'static str {
    match risk {
        ToolRisk::Classified(RiskClass::R0) => "R0",
        ToolRisk::Classified(RiskClass::R1) => "R1",
        ToolRisk::Classified(RiskClass::R2) => "R2",
        ToolRisk::Classified(RiskClass::R3) => "R3",
        ToolRisk::Classified(RiskClass::R4) => "R4",
        ToolRisk::Classified(RiskClass::R5) => "R5",
        ToolRisk::Unclassified => "unclassified",
    }
}

fn level_label(level: PolicyLevel) -> &'static str {
    match level {
        PolicyLevel::L0Local => "L0Local",
        PolicyLevel::L1SharedRead => "L1SharedRead",
        PolicyLevel::L2Contributor => "L2Contributor",
        PolicyLevel::L3Maintainer => "L3Maintainer",
        PolicyLevel::L4Admin => "L4Admin",
        PolicyLevel::L5Owner => "L5Owner",
    }
}
