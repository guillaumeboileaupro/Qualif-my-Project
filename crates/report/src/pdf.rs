//! Rapport PDF : texte paginé, déterministe, sans script, lien ni ressource externe. Les polices
//! standard `Courier` ne couvrent que l'alphabet latin occidental ; un autre caractère devient `?`,
//! et le document renvoie alors au rapport HTML.

use std::fmt::Write as _;

use qmp_contracts::{plan::CampaignPlan, result::CampaignResult};
use qmp_domain::ControlStatus;

use crate::text::{self, Facts, clean};

/// A4 en points.
const WIDTH: usize = 595;
const HEIGHT: usize = 842;
const MARGIN: usize = 50;
const LEADING: usize = 13;
/// Courier 9 points : 5,4 points par caractère.
const COLUMNS: usize = (WIDTH - 2 * MARGIN) * 10 / 54;
/// Lignes par page, pied de page exclu.
const ROWS: usize = (HEIGHT - 2 * MARGIN) / LEADING - 2;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Title,
    Bold,
    Plain,
    Status(ControlStatus),
}

struct Line {
    style: Style,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Document {
    lines: Vec<Line>,
    replaced: bool,
}

/// Octet `WinAnsi` d'un caractère, s'il existe.
fn ansi(c: char) -> Option<u8> {
    match c {
        ' '..='~' => u8::try_from(c).ok(),
        '\u{a0}'..='\u{ff}' => u8::try_from(u32::from(c)).ok(),
        '€' => Some(0x80),
        '…' => Some(0x85),
        'Œ' => Some(0x8c),
        '‘' => Some(0x91),
        '’' => Some(0x92),
        '“' => Some(0x93),
        '”' => Some(0x94),
        '•' => Some(0x95),
        '–' => Some(0x96),
        '—' => Some(0x97),
        'œ' => Some(0x9c),
        _ => None,
    }
}

impl Document {
    fn encode(&mut self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '→' => out.extend(b"->"),
                '\t' => out.push(b' '),
                c => out.push(ansi(c).unwrap_or_else(|| {
                    self.replaced = true;
                    b'?'
                })),
            }
        }
        out
    }

    /// Texte coupé aux espaces, au milieu d'un mot seulement s'il dépasse la ligne.
    fn text(&mut self, style: Style, indent: usize, text: &str) {
        let width = COLUMNS - indent;
        for paragraph in clean(text).split('\n') {
            let bytes = self.encode(paragraph);
            let mut rest = bytes.as_slice();
            loop {
                let (line, next) = if rest.len() <= width {
                    (rest, &[][..])
                } else {
                    match rest[..=width].iter().rposition(|b| *b == b' ') {
                        Some(cut) if cut > 0 => (&rest[..cut], &rest[cut + 1..]),
                        _ => rest.split_at(width),
                    }
                };
                let mut bytes = vec![b' '; indent];
                bytes.extend(line);
                self.lines.push(Line { style, bytes });
                if next.is_empty() {
                    break;
                }
                rest = next;
            }
        }
    }

    fn blank(&mut self) {
        self.text(Style::Plain, 0, "");
    }

    /// Titre de section, jamais seul en bas de page.
    fn title(&mut self, text: &str) {
        self.blank();
        while ROWS - self.lines.len() % ROWS < 4 {
            self.blank();
        }
        self.text(Style::Title, 0, text);
    }

    fn facts(&mut self, indent: usize, facts: &Facts) {
        for (name, value) in facts {
            self.text(Style::Plain, indent, &format!("{name} : {value}"));
        }
    }

    fn items(&mut self, indent: usize, items: impl IntoIterator<Item = String>) {
        for item in items {
            self.text(Style::Plain, indent, &format!("- {item}"));
        }
    }

    /// Contenu d'une page. Les textes sont en hexadécimal : aucun ne peut sortir de sa chaîne.
    fn page(lines: &[Line], number: usize, count: usize) -> String {
        let mut out = String::from("BT\n");
        let top = HEIGHT - MARGIN;
        let _ = writeln!(out, "{LEADING} TL {MARGIN} {top} Td");
        for line in lines {
            let (font, color) = match line.style {
                Style::Title => ("/F2 9 Tf", "0.114 0.427 0.553 rg"),
                Style::Bold => ("/F2 9 Tf", "0.161 0.153 0.149 rg"),
                Style::Plain => ("/F1 9 Tf", "0.161 0.153 0.149 rg"),
                Style::Status(ControlStatus::Conforme) => ("/F2 9 Tf", "0.184 0.435 0.306 rg"),
                Style::Status(ControlStatus::NonConforme) => ("/F2 9 Tf", "0.631 0.180 0.216 rg"),
                Style::Status(_) => ("/F2 9 Tf", "0.478 0.341 0 rg"),
            };
            let _ = write!(out, "{font} {color} <");
            for byte in &line.bytes {
                let _ = write!(out, "{byte:02x}");
            }
            out.push_str("> Tj T*\n");
        }
        let _ = write!(
            out,
            "ET\nBT /F1 8 Tf 0.38 0.36 0.34 rg {MARGIN} {} Td (page {number} / {count}) Tj ET\n",
            MARGIN - 15
        );
        out
    }

    fn render(&self) -> Vec<u8> {
        let pages: Vec<&[Line]> = self.lines.chunks(ROWS).collect();
        // Objets : 1 catalogue, 2 pages, 3 et 4 polices, 5 informations, puis page et contenu.
        let kids: Vec<String> = (0..pages.len())
            .map(|i| format!("{} 0 R", 6 + 2 * i))
            .collect();
        let font = |name: &str| {
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{name} /Encoding /WinAnsiEncoding >>"
            )
        };
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R /Lang (fr-FR) \
             /ViewerPreferences << /DisplayDocTitle true >> >>"
                .to_owned(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                pages.len()
            ),
            font("Courier"),
            font("Courier-Bold"),
            "<< /Title (Rapport de qualification) /Producer (Qualif-my-Project) >>".to_owned(),
        ];
        for (i, lines) in pages.iter().enumerate() {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] \
                 /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {} 0 R >>",
                7 + 2 * i
            ));
            let content = Self::page(lines, i + 1, pages.len());
            objects.push(format!(
                "<< /Length {} >>\nstream\n{content}endstream",
                content.len()
            ));
        }
        let mut out = String::from("%PDF-1.4\n");
        let mut table = String::from("0000000000 65535 f \n");
        for (i, object) in objects.iter().enumerate() {
            let _ = writeln!(table, "{:010} 00000 n ", out.len());
            let _ = write!(out, "{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let (start, size) = (out.len(), objects.len() + 1);
        let _ = write!(
            out,
            "xref\n0 {size}\n{table}trailer\n<< /Size {size} /Root 1 0 R /Info 5 0 R >>\n\
             startxref\n{start}\n%%EOF\n"
        );
        out.into_bytes()
    }
}

pub fn report(r: &CampaignResult, plan: &CampaignPlan) -> Vec<u8> {
    let mut doc = Document::default();
    doc.text(Style::Title, 0, "RAPPORT DE QUALIFICATION");
    doc.blank();
    doc.facts(0, &text::summary(r));
    doc.title("LIMITES");
    doc.items(0, r.limits.iter().map(text::limit));
    doc.title("CONTRÔLES");
    for c in &r.controls {
        let head = format!(
            "{} {} : {}",
            c.id,
            text::axis(c.axis),
            text::status(c.status)
        );
        doc.text(Style::Status(c.status), 0, &head);
        doc.text(Style::Plain, 2, &c.justification);
        doc.facts(2, &text::control(c));
        let proofs = c.evidence.iter().map(|e| format!("preuve {}", e.as_str()));
        doc.items(2, proofs);
        doc.items(
            2,
            c.anomalies.iter().map(|a| {
                let (risk, seen) = (text::risk(a.risk), text::confirmation(a.confirmation));
                format!("{risk}, {seen} : {}", text::finding(&a.finding))
            }),
        );
        doc.items(2, text::unlisted(c));
        doc.blank();
    }
    doc.title("EXIGENCES");
    if r.requirements.is_empty() {
        doc.text(Style::Plain, 0, text::NO_REQUIREMENT);
    }
    for q in &r.requirements {
        let head = format!("{} : {}", q.id, text::status(q.status));
        doc.text(Style::Status(q.status), 0, &head);
        for line in [&q.text, &q.justification, &text::origin(q)] {
            doc.text(Style::Plain, 2, line);
        }
        doc.items(2, q.traces.iter().map(text::trace));
        doc.blank();
    }
    if let Some(c) = &r.comparison {
        doc.title("PATCH CANDIDAT");
        doc.text(Style::Bold, 0, text::outcome(c.outcome));
        let base = format!("Campagne d'origine : {}", c.base_campaign.0);
        doc.text(Style::Plain, 0, &base);
        doc.items(0, text::comparison(c));
    }
    if let Some(ai) = &r.ai {
        doc.title("AVIS IA CONSULTATIFS");
        doc.text(Style::Plain, 0, text::ADVICE);
        for a in &ai.assessments {
            let split = if a.divergent { ", avis divergents" } else { "" };
            doc.text(Style::Bold, 0, &format!("{}{split}", a.control));
            for v in std::iter::once(&a.primary).chain(&a.confrontation) {
                doc.text(Style::Plain, 2, &text::opinion(v));
            }
        }
        if !ai.unreviewed.is_empty() {
            let names = format!("Contrôles non examinés : {}", ai.unreviewed.join(", "));
            doc.text(Style::Plain, 0, &names);
        }
    }
    doc.title("CONFIGURATION ET VERSIONS");
    doc.facts(0, &text::configuration(plan));
    doc.title("CETTE ARCHIVE");
    doc.text(Style::Plain, 0, text::ABOUT);
    if doc.replaced {
        let note = "Des caractères hors de l'alphabet latin sont remplacés par « ? » dans ce PDF : \
                    voir report.html.";
        doc.text(Style::Plain, 0, note);
    }
    doc.render()
}
