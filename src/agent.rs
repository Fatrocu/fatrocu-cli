//! A planner selects capabilities. Scope, permission checks and evidence stay local.
use crate::{
    inference::Endpoint,
    model::{Document, DocumentKind, Profile, ReviewStatus},
    reconciliation::{self as rec, Ledger, Status},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    ListDocuments,
    InspectDocument,
    FindDuplicates,
    SearchAccountingRecords,
    CheckZReportSequence,
    PrepareImport,
    DraftClientMessage,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    tools: Vec<Tool>,
}

#[derive(Default, Clone)]
pub struct Request {
    pub profiles: Vec<String>,
    pub month: String,
    pub task: String,
    pub allow_draft: bool,
    pub allow_preview: bool,
    pub english: bool,
}

#[derive(Debug, Serialize)]
pub struct Source {
    pub id: String,
    pub revision: u64,
    pub kind: DocumentKind,
    pub date: String,
    pub number: String,
}
impl From<&Document> for Source {
    fn from(d: &Document) -> Self {
        Self {
            id: d.id.clone(),
            revision: d.revision,
            kind: d.kind,
            date: d.value("date").into(),
            number: d.value("document_number").into(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub label: &'static str,
    pub detail: String,
    pub sources: Vec<Source>,
    pub ledger_lines: Vec<u64>,
}
#[derive(Debug, Serialize)]
pub struct Step {
    pub tool: Tool,
    pub count: usize,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub profile_id: String,
    pub steps: Vec<Step>,
    pub findings: Vec<Finding>,
    pub draft: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct Run {
    pub run_id: String,
    pub month: String,
    pub reports: Vec<Report>,
}

fn normalize(task: &str) -> String {
    task.replace('İ', "i")
        .to_lowercase()
        .replace('ı', "i")
        .replace('ş', "s")
        .replace('ö', "o")
        .replace('ü', "u")
        .replace('ç', "c")
}
fn offline(lower: &str) -> Plan {
    use Tool::*;
    let has = |terms: &[&str]| terms.iter().any(|s| lower.contains(s));
    let mut tools = vec![];
    if has(&[
        "belgeleri listele",
        "belge listele",
        "list document",
        "show document",
    ]) {
        tools.push(ListDocuments);
    }
    if has(&[
        "okunam",
        "bulanik",
        "eksik alan",
        "unreadable",
        "blur",
        "inspect",
        "missing field",
    ]) {
        tools.push(InspectDocument);
    }
    if has(&["mukerrer", "kopya", "tekrar", "duplicate", "copies"]) {
        tools.push(FindDuplicates);
    }
    if has(&[
        "mutabakat",
        "defter",
        "ledger",
        "reconcile",
        "muhasebe kay",
        "csv",
    ]) {
        tools.push(SearchAccountingRecords);
    }
    if has(&[
        "z rapor", "z report", "z-report", "z-rapor", "z bosluk", "z gap",
    ]) {
        tools.push(CheckZReportSequence);
    }
    if has(&[
        "aktarim",
        "aktarma",
        "import preview",
        "prepare import",
        "onayli belg",
        "approved document",
    ]) {
        tools.push(PrepareImport);
    }
    if has(&[
        "mesaj",
        "taslak",
        "draft message",
        "client message",
        "draft a message",
    ]) {
        tools.push(DraftClientMessage);
    }
    Plan { tools }
}

pub fn recipe(task: &str) -> Result<Vec<Tool>> {
    let req = Request {
        task: task.into(),
        month: crate::reconciliation::current_month(),
        allow_draft: true,
        allow_preview: true,
        ..Default::default()
    };
    plan(&req, None, true)
}
pub enum Planner<'a> {
    Endpoint(&'a Endpoint, bool),
    ChatGPT(&'a crate::chatgpt::Session, usize),
}
fn plan(req: &Request, endpoint: Option<Planner<'_>>, ledger: bool) -> Result<Vec<Tool>> {
    use Tool::*;
    let mut allowed = vec![
        ListDocuments,
        InspectDocument,
        FindDuplicates,
        CheckZReportSequence,
    ];
    if ledger {
        allowed.push(SearchAccountingRecords);
    }
    if req.allow_preview {
        allowed.push(PrepareImport);
    }
    if req.allow_draft {
        allowed.push(DraftClientMessage);
    }
    let task = normalize(&req.task);
    ensure!(
        !task.contains("n't") && !task.contains("n’t"),
        "Unsupported task"
    );
    let months = [
        "ocak",
        "subat",
        "mart",
        "nisan",
        "mayis",
        "haziran",
        "temmuz",
        "agustos",
        "eylul",
        "ekim",
        "kasim",
        "aralik",
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    for word in task.split(|c: char| !c.is_alphanumeric()) {
        if word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit()) && word.starts_with("20") {
            ensure!(word == &req.month[..4], "Check task period");
        }
        ensure!(
            !matches!(
                word,
                "sil"
                    | "gonder"
                    | "onayla"
                    | "delete"
                    | "approve"
                    | "post"
                    | "export"
                    | "send"
                    | "not"
                    | "never"
                    | "without"
                    | "except"
                    | "haric"
                    | "yapma"
                    | "hazirlama"
                    | "olusturma"
                    | "gonderme"
                    | "silme"
                    | "listeleme"
                    | "dont"
                    | "skip"
                    | "exclude"
                    | "gonderin"
                    | "onaylayin"
            ),
            "Unsupported task"
        );
        if let Some(i) = months.iter().position(|m| *m == word) {
            ensure!(
                req.month[5..].parse::<usize>()? == i % 12 + 1,
                "Check task period"
            );
        }
    }
    for word in task.split(|c: char| !c.is_ascii_digit() && c != '-') {
        let token = word.trim_matches(|c: char| !c.is_ascii_digit());
        if token.len() >= 7
            && token.as_bytes()[4] == b'-'
            && token.as_bytes()[..4].iter().all(u8::is_ascii_digit)
        {
            ensure!(token.starts_with(&req.month), "Check task period");
        }
    }
    let plan: Plan = if let Some(model) = endpoint {
        let prompt = format!(
            "Choose only checks requested by the operator. Return JSON only: {{\"tools\":[...]}}. Use unique strings from {}. No arguments. For an unsupported request return an empty list. For a message include its source checks. Task: {}",
            serde_json::to_string(&allowed)?,
            serde_json::to_string(&req.task)?
        );
        let raw = match model {
            Planner::Endpoint(endpoint, consent) => endpoint.plan(&prompt, consent)?,
            Planner::ChatGPT(session, i) => session.respond(i, &prompt)?,
        };
        serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("Invalid tool plan"))?
    } else {
        offline(&task)
    };
    ensure!(
        !plan.tools.is_empty() && plan.tools.len() <= 7,
        "Unsupported task"
    );
    for (i, t) in plan.tools.iter().enumerate() {
        ensure!(!plan.tools[..i].contains(t), "Repeated tool");
        ensure!(
            *t != SearchAccountingRecords || ledger,
            "Attach a ledger for this taxpayer"
        );
        ensure!(allowed.contains(t), "Tool permission denied");
    }
    ensure!(
        !plan.tools.contains(&DraftClientMessage)
            || plan.tools.iter().any(|t| matches!(
                t,
                InspectDocument | CheckZReportSequence | SearchAccountingRecords
            )),
        "Choose checks for the draft"
    );
    // The model cannot run a preview before its evidence is available.
    allowed.retain(|t| plan.tools.contains(t));
    Ok(allowed)
}

pub fn run(
    req: &Request,
    profiles: &[Profile],
    documents: &[Document],
    ledger: Option<&Ledger>,
    endpoint: Option<(&Endpoint, bool)>,
    cancel: &AtomicBool,
) -> Result<Run> {
    run_planned(
        req,
        profiles,
        documents,
        ledger,
        endpoint.map(|(e, c)| Planner::Endpoint(e, c)),
        cancel,
    )
}
pub fn run_planned(
    req: &Request,
    profiles: &[Profile],
    documents: &[Document],
    ledger: Option<&Ledger>,
    endpoint: Option<Planner<'_>>,
    cancel: &AtomicBool,
) -> Result<Run> {
    let active = || {
        ensure!(!cancel.load(Ordering::Relaxed), "Task cancelled");
        Ok::<_, anyhow::Error>(())
    };
    active()?;
    ensure!(
        !req.task.trim().is_empty() && req.task.len() <= 2048,
        "Enter a short task"
    );
    ensure!(
        !req.profiles.is_empty()
            && req.profiles.iter().collect::<BTreeSet<_>>().len() == req.profiles.len(),
        "Select distinct taxpayers"
    );
    ensure!(
        ledger.is_none() || req.profiles.len() == 1,
        "Use one taxpayer per ledger"
    );
    let selected = req
        .profiles
        .iter()
        .map(|id| {
            profiles
                .iter()
                .find(|p| p.id == *id)
                .context("Unknown taxpayer")
        })
        .collect::<Result<Vec<_>>>()?;
    rec::validate_scope(selected[0], &req.month, ledger)?;
    let tools = plan(req, endpoint, ledger.is_some())?;
    active()?;
    let mut run = Run {
        run_id: uuid::Uuid::new_v4().to_string(),
        month: req.month.clone(),
        reports: vec![],
    };
    for p in selected {
        active()?;
        let mut out = Report {
            profile_id: p.id.clone(),
            steps: vec![],
            findings: vec![],
            draft: None,
        };
        let scoped = || {
            documents.iter().filter(|d| {
                d.profile_id == p.id
                    && d.value("date").get(..7) == Some(&req.month)
                    && chrono::NaiveDate::parse_from_str(d.value("date"), "%Y-%m-%d").is_ok()
            })
        };
        let mut notes = vec![];
        let mut observations = vec![];
        let mut compared = false;
        use Tool::*;
        for &tool in &tools {
            active()?;
            let before = out.findings.len();
            match tool {
                ListDocuments | InspectDocument | PrepareImport => {
                    for d in scoped() {
                        active()?;
                        let (label, detail) = match tool {
                            ListDocuments => ("Document", String::new()),
                            PrepareImport if d.status == ReviewStatus::Approved => (
                                "Approved preview",
                                format!("{} {}", d.value("gross_total"), d.value("currency")),
                            ),
                            InspectDocument
                                if d.status == ReviewStatus::Review
                                    && matches!(
                                        d.kind,
                                        DocumentKind::Receipt | DocumentKind::Utts
                                    ) =>
                            {
                                let unclear = d.ocr.as_ref().is_some_and(|o| {
                                    o.image_warning.is_some() || !o.conflicts.is_empty()
                                });
                                let missing = d.value("document_number").trim().is_empty()
                                    || d.value("gross_total").trim().is_empty();
                                if !unclear && !missing {
                                    continue;
                                }
                                let date = d.value("date");
                                let n = d.value("document_number");
                                let safe = if n.len() <= 48
                                    && n.chars()
                                        .all(|c| c.is_ascii_alphanumeric() || "-./".contains(c))
                                {
                                    n
                                } else {
                                    ""
                                };
                                let suffix = if safe.is_empty() {
                                    String::new()
                                } else {
                                    format!(" #{safe}")
                                };
                                notes.push(if req.english {
                                    format!("• Please check the receipt dated {date}{suffix} and share a clearer copy if needed.")
                                } else {
                                    format!("• {date} tarihli{suffix} fişi kontrol edip gerekirse daha net bir kopyasını paylaşabilir misiniz?")
                                });
                                (
                                    if unclear {
                                        "Unclear reading"
                                    } else {
                                        "Missing number or total"
                                    },
                                    String::new(),
                                )
                            }
                            _ => continue,
                        };
                        out.findings.push(Finding {
                            label,
                            detail,
                            sources: vec![d.into()],
                            ledger_lines: vec![],
                        });
                    }
                }
                FindDuplicates => {
                    for f in rec::check_period(p, documents, Some(&req.month)) {
                        let label = match f.reason {
                            rec::Reason::ExactCopy => "Exact copy",
                            rec::Reason::PossibleDuplicate => "Possible duplicate",
                            rec::Reason::AmountMismatch => "Amount mismatch",
                            rec::Reason::DifferentTaxpayer => "Different taxpayer",
                        };
                        out.findings.push(Finding {
                            label,
                            detail: String::new(),
                            sources: std::iter::once(f.document)
                                .chain(f.reference)
                                .map(Source::from)
                                .collect(),
                            ledger_lines: vec![],
                        });
                    }
                }
                SearchAccountingRecords | CheckZReportSequence => {
                    if !compared {
                        observations = rec::compare(
                            p,
                            &req.month,
                            documents,
                            if tools.contains(&SearchAccountingRecords) {
                                ledger
                            } else {
                                None
                            },
                        )?;
                        compared = true;
                    }
                    for g in &observations {
                        use Status::*;
                        let sequence = matches!(g.status, Gap | Reset)
                            || (g.status == Incomplete
                                && g.documents
                                    .first()
                                    .is_some_and(|d| d.kind == DocumentKind::ZReport));
                        if sequence != (tool == CheckZReportSequence)
                            && !(tool == SearchAccountingRecords
                                && !tools.contains(&CheckZReportSequence)
                                && g.status == Incomplete)
                        {
                            continue;
                        }
                        let label = match g.status {
                            Gap => "Possible Z gap",
                            Reset => "Check counter reset",
                            Incomplete => "Check missing fields",
                            WrongTaxpayer => "Different taxpayer",
                            Matched => "Matched",
                            MissingDocument => "Document not found",
                            MissingRecord => "Not in ledger",
                            AmountMismatch => "Amount mismatch",
                            CurrencyMismatch => "Currency mismatch",
                            Ambiguous => "Multiple candidates",
                            IdentityConflict => "File and record disagree",
                        };
                        out.findings.push(Finding {
                            label,
                            detail: g.detail.clone(),
                            sources: g.documents.iter().copied().map(Source::from).collect(),
                            ledger_lines: g.records.iter().map(|r| r.line).collect(),
                        });
                    }
                }
                DraftClientMessage => {
                    observations.retain(|g| {
                        g.status != Status::Gap || tools.contains(&CheckZReportSequence)
                    });
                    out.draft = rec::draft_with_notes(
                        p,
                        &req.month,
                        &observations,
                        !req.english,
                        std::mem::take(&mut notes),
                    );
                }
            }
            out.steps.push(Step {
                tool,
                count: if tool == DraftClientMessage {
                    usize::from(out.draft.is_some())
                } else {
                    out.findings.len() - before
                },
            });
        }
        active()?;
        run.reports.push(out);
    }
    Ok(run)
}
