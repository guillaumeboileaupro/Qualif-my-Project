//! Rapport `JUnit` XML : un cas par contrôle et par exigence, pour les outils d'intégration continue.
//! `non_conforme` est un échec ; `non_verifie` et `non_applicable` sont ignorés avec leur raison,
//! jamais comptés comme réussis.

use std::fmt::Write as _;

use qmp_contracts::result::CampaignResult;
use qmp_domain::ControlStatus;

use crate::{html::esc, text};

struct Case {
    class: String,
    name: String,
    status: ControlStatus,
    message: String,
    details: Vec<String>,
    millis: u64,
}

fn seconds(millis: u64) -> String {
    format!("{}.{:03}", millis / 1000, millis % 1000)
}

fn suite(out: &mut String, name: &str, cases: &[Case]) {
    let failed = |c: &&Case| c.status == ControlStatus::NonConforme;
    let ran = |c: &&Case| c.status == ControlStatus::Conforme || failed(c);
    let _ = writeln!(
        out,
        r#"<testsuite name="{name}" tests="{}" failures="{}" errors="0" skipped="{}" time="{}">"#,
        cases.len(),
        cases.iter().filter(failed).count(),
        cases.iter().filter(|c| !ran(c)).count(),
        seconds(cases.iter().map(|c| c.millis).sum())
    );
    for c in cases {
        let _ = write!(
            out,
            r#"<testcase classname="{}" name="{}" time="{}">"#,
            esc(&c.class),
            esc(&c.name),
            seconds(c.millis)
        );
        let message = format!("{} : {}", text::status(c.status), c.message);
        let message = esc(&message);
        let details = esc(&c.details.join("\n"));
        let _ = match c.status {
            ControlStatus::Conforme => Ok(()),
            ControlStatus::NonConforme => {
                write!(
                    out,
                    r#"<failure type="non_conforme" message="{message}">{details}</failure>"#
                )
            }
            ControlStatus::NonVerifie | ControlStatus::NonApplicable => {
                write!(out, r#"<skipped message="{message}"/>"#)
            }
        };
        // Détails d'un contrôle non jugé : un signalement non confirmé reste visible.
        if !details.is_empty() && !failed(&c) {
            let _ = write!(out, "<system-out>{details}</system-out>");
        }
        out.push_str("</testcase>\n");
    }
    out.push_str("</testsuite>\n");
}

pub fn report(r: &CampaignResult) -> String {
    let controls: Vec<Case> = r
        .controls
        .iter()
        .map(|c| Case {
            class: format!("{}.{}", text::word(&c.component), text::axis(c.axis)),
            name: format!("{} {}", c.id, text::word(&c.tool)),
            status: c.status,
            message: c.justification.clone(),
            details: c
                .anomalies
                .iter()
                .map(|a| {
                    let (risk, seen) = (text::risk(a.risk), text::confirmation(a.confirmation));
                    format!("{risk}, {seen} : {}", text::finding(&a.finding))
                })
                .chain(text::unlisted(c))
                .collect(),
            millis: c.measures.iter().map(|m| m.duration_ms).sum(),
        })
        .collect();
    let requirements: Vec<Case> = r
        .requirements
        .iter()
        .map(|q| Case {
            class: text::word(&q.document),
            name: format!("{} {}", q.id, q.text),
            status: q.status,
            message: q.justification.clone(),
            details: q.traces.iter().map(text::trace).collect(),
            millis: 0,
        })
        .collect();
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
    suite(&mut out, "contrôles", &controls);
    suite(&mut out, "exigences", &requirements);
    out.push_str("</testsuites>\n");
    out
}
