//! Rapport SARIF 2.1.0, pour les contrôles compatibles : analyse statique, audit de dépendances et
//! recherche de secrets.
//! Les échecs de tests n'ont pas de position dans le code : ils restent dans les autres rapports.

use std::{collections::BTreeSet, fmt::Write as _};

use qmp_contracts::{
    observation::Finding,
    plan::{CampaignPlan, ComponentRoot, Tool},
    result::{Anomaly, CampaignResult, ControlResult, Risk, VerdictReason},
};
use serde_json::{Value, json};

use crate::text;

const fn compatible(tool: Tool) -> bool {
    matches!(
        tool,
        Tool::Bandit | Tool::PipAudit | Tool::NpmAudit | Tool::CargoAudit | Tool::Gitleaks
    )
}

/// Chemin relatif au dépôt, encodé comme une URI.
fn uri(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Les outils travaillent dans le dossier du composant : leurs chemins y sont relatifs.
fn in_repository(component: &ComponentRoot, path: &str) -> String {
    let path = path.trim_start_matches("./");
    match component.as_str() {
        "." => path.to_owned(),
        root => format!("{root}/{path}"),
    }
}

/// Fichier qui déclare les dépendances d'un composant : son verrou, sinon son manifeste.
fn declared_in(plan: &CampaignPlan, component: &ComponentRoot, tool: Tool) -> Option<String> {
    use qmp_contracts::plan::Language::{Javascript, Python, Rust, Typescript};
    let speaks = |language| match tool {
        Tool::PipAudit => language == Python,
        Tool::NpmAudit => matches!(language, Javascript | Typescript),
        Tool::CargoAudit => language == Rust,
        _ => false,
    };
    let found = plan
        .components
        .iter()
        .find(|c| c.root == *component && speaks(c.language))?;
    let file = found.lockfiles.first().or(found.manifests.first())?;
    Some(file.clone().into())
}

fn result(plan: &CampaignPlan, c: &ControlResult, tool: Tool, a: &Anomaly) -> Option<Value> {
    let (rule, location) = match &a.finding {
        Finding::TestFailure { .. } => return None,
        Finding::CodeIssue {
            rule, path, line, ..
        }
        | Finding::Secret {
            rule, path, line, ..
        } => {
            let file = uri(&in_repository(&c.component, path));
            let mut physical = json!({"artifactLocation": {"uri": file}});
            // SARIF compte les lignes à partir de 1.
            if *line > 0 {
                physical["region"] = json!({"startLine": line});
            }
            (rule, Some(physical))
        }
        Finding::Vulnerability { id, .. } => {
            let file = declared_in(plan, &c.component, tool);
            let file = file.map(|f| json!({"artifactLocation": {"uri": uri(&f)}}));
            (id, file)
        }
    };
    let level = match a.risk {
        Risk::High => "error",
        Risk::Medium => "warning",
        Risk::Low => "note",
    };
    let locations: Vec<Value> = location
        .map(|l| json!({"physicalLocation": l}))
        .into_iter()
        .collect();
    let mut properties = json!({"confirmation": a.confirmation, "control": c.id});
    // Secret de l'historique : l'emplacement est celui du commit qui l'a ajouté, pas forcément
    // un fichier du commit qualifié.
    if let Finding::Secret {
        commit: Some(commit),
        ..
    } = &a.finding
    {
        properties["commit"] = json!(commit);
    }
    Some(json!({
        "ruleId": text::clean(rule),
        "level": level,
        "message": {"text": text::clean(&text::finding(&a.finding))},
        "locations": locations,
        "properties": properties,
    }))
}

fn run(plan: &CampaignPlan, commit: &str, c: &ControlResult, tool: Tool) -> Value {
    let results: Vec<Value> = c
        .anomalies
        .iter()
        .filter_map(|a| result(plan, c, tool, a))
        .collect();
    let rules: BTreeSet<&str> = results
        .iter()
        .filter_map(|r| r["ruleId"].as_str())
        .collect();
    let rules: Vec<Value> = rules.into_iter().map(|id| json!({"id": id})).collect();
    let mut driver = json!({"name": tool, "rules": rules});
    if let Some(version) = &c.tool_version {
        driver["version"] = json!(text::clean(version));
    }
    // Un outil qui n'a pas tourné ne doit pas passer pour une analyse sans constat.
    let ran = !matches!(
        c.reason,
        VerdictReason::ToolNotRun { .. }
            | VerdictReason::StepRefused { .. }
            | VerdictReason::BudgetExhausted
            | VerdictReason::NoRegisteredTool
    );
    let notes = std::iter::once(text::clean(&c.justification)).chain(text::unlisted(c));
    let level = match c.reason {
        _ if !ran => "error",
        VerdictReason::PartialAnalysis => "warning",
        _ => "note",
    };
    let notes: Vec<Value> = notes
        .map(|n| json!({"level": level, "message": {"text": n}}))
        .collect();
    json!({
        "tool": {"driver": driver},
        "automationDetails": {"id": format!("{}/", c.id)},
        "invocations": [{"executionSuccessful": ran, "toolExecutionNotifications": notes}],
        "results": results,
        "properties": {
            "status": c.status,
            "component": c.component,
            "commit": commit,
        },
    })
}

pub fn report(r: &CampaignResult, plan: &CampaignPlan) -> Value {
    let runs: Vec<Value> = r
        .controls
        .iter()
        .filter_map(|c| c.tool.filter(|t| compatible(*t)).map(|t| (c, t)))
        .map(|(c, tool)| run(plan, r.commit_sha.as_str(), c, tool))
        .collect();
    json!({
        "$schema": "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": runs,
    })
}
