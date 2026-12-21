use super::export::claim_from_row;
use super::retrieval::{MAX_EXCERPT_BYTES, bounded_excerpt};
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeSet;

const LINK_TIME_LIMITATION: &str = "claim evidence links have no recorded timestamp; evidence visibility is filtered by source and evidence timestamps only, so a later link to older evidence can appear in an earlier snapshot";
const DELETED_DATA_LIMITATION: &str = "tombstoned sources, deleted evidence and retracted claims are excluded from both snapshots; deletions are not reported as belief or evidence changes";

/// Request for one claim's visible evidence dossier.
#[derive(Debug, Deserialize)]
pub struct EvidenceDossierInput {
    pub tenant_id: TenantId,
    pub person_id: PersonId,
    pub claim_id: ClaimId,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub enabled_features: Vec<String>,
}

/// One visible evidence link in a claim dossier.
///
/// Quotes are bounded to the same 4096 UTF-8 byte cap as retrieval excerpts and
/// report `quote_truncated` when cut.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DossierEvidence {
    pub evidence_id: EvidenceId,
    pub source_id: SourceId,
    pub source_revision: u64,
    pub relation: EvidenceRelation,
    pub confidence_basis_points: u16,
    pub quote: String,
    pub quote_truncated: bool,
    pub recorded_at: Timestamp,
    pub source_kind: SourceKind,
    pub source_captured_at: Timestamp,
    pub source_recorded_at: Timestamp,
}

/// Bounded evidence view for one non-retracted claim with visible support.
///
/// This is an evidence view, not a retrieval read: accepted or superseded claims
/// are returned in any tier and processing state (including archive, pending,
/// and blocked) when they have a visible supporting link. Retracted claims and
/// claims without visible support return `NotFound`.
///
/// Deleted evidence, evidence from deleted sources, and feature-gated sources not
/// listed in `enabled_features` are never returned. Deleted links from unflagged
/// or enabled-feature sources appear as an incompleteness gap; feature-gated
/// links (including gated deleted links) are omitted without a gap. `limit`
/// (default 10, maximum 100) caps each of `supports` and `contradictions`
/// independently, ordered by evidence ID. `superseded_by` and `replaces` list all
/// durable correction IDs for this claim and may name claims that are not
/// currently visible. Responses over the 1,000,000-byte read page limit fail
/// explicitly.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct EvidenceDossier {
    pub claim: Claim,
    pub superseded_by: Vec<ClaimId>,
    pub replaces: Vec<ClaimId>,
    pub supports: Vec<DossierEvidence>,
    pub contradictions: Vec<DossierEvidence>,
    pub contested: bool,
    pub complete: bool,
    pub gaps: Vec<String>,
}

/// Request for a bitemporal comparison of beliefs under one exact subject and
/// predicate.
#[derive(Clone, Debug, Deserialize)]
pub struct TemporalCompareInput {
    pub tenant_id: TenantId,
    pub person_id: PersonId,
    pub subject: String,
    pub predicate: String,
    pub from: TemporalQuery,
    pub to: TemporalQuery,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub enabled_features: Vec<String>,
}

/// One claim visible at a bitemporal point.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TemporalBelief {
    pub claim: Claim,
    /// Visible supporting evidence IDs, ordered by evidence ID and capped by `limit`.
    pub support_evidence_ids: Vec<EvidenceId>,
    /// Visible contradicting evidence IDs, ordered by evidence ID and capped by `limit`.
    pub contradiction_evidence_ids: Vec<EvidenceId>,
}

/// Beliefs observed at one `(valid_at, recorded_at)` point.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TemporalSnapshot {
    pub valid_at: Timestamp,
    pub recorded_at: Timestamp,
    /// Up to `limit` beliefs, ordered newest recorded first then claim ID.
    pub beliefs: Vec<TemporalBelief>,
    /// True when the claim list or any evidence ID list was truncated by `limit`.
    pub truncated: bool,
}

/// Difference between beliefs and visible evidence at two bitemporal points.
///
/// `gained_*` and `lost_*` are computed from the full matching claim and visible
/// evidence sets at each point, independent of `limit`. Snapshots are limited
/// displays; `complete`/`gaps` report snapshot or evidence-list truncation and a
/// no-match gap when neither point has a visible matching claim. `limitations`
/// lists inherent omissions: missing link timestamps and excluded deleted data.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TemporalComparison {
    pub subject: String,
    pub predicate: String,
    pub from: TemporalSnapshot,
    pub to: TemporalSnapshot,
    pub gained_claims: Vec<ClaimId>,
    pub lost_claims: Vec<ClaimId>,
    pub evidence_gained: Vec<EvidenceId>,
    pub evidence_lost: Vec<EvidenceId>,
    pub complete: bool,
    pub gaps: Vec<String>,
    pub limitations: Vec<String>,
}

impl MemoryDb {
    /// Read one scoped claim with all visible support and contradiction links.
    ///
    /// This is a read-only evidence view on one database snapshot. It does not
    /// change claim status, adjudicate contradictions, record exposure statistics,
    /// or expose deleted evidence. Retracted claims and claims without visible
    /// support return `NotFound`; claims in any tier or processing state are
    /// otherwise inspectable. Deleted links and limit-omitted links are reported
    /// through `gaps`.
    pub fn evidence_dossier(&self, input: EvidenceDossierInput) -> Result<EvidenceDossier> {
        require_scope(&input.tenant_id, &input.person_id)?;
        let limit = bounded_limit(input.limit);
        let features_json = serde_json::to_string(&input.enabled_features)?;
        let transaction = self.connection.unchecked_transaction()?;
        let connection: &Connection = &transaction;
        let claim = read_claim(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &features_json,
        )?;
        let (supports, supports_truncated) = dossier_evidence(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &EvidenceRelation::Supports,
            &features_json,
            limit,
        )?;
        let (contradictions, contradictions_truncated) = dossier_evidence(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &EvidenceRelation::Contradicts,
            &features_json,
            limit,
        )?;
        let superseded_by = superseding_claims(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
        )?;
        let replaces = replaced_claims(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
        )?;
        let unavailable = unavailable_link_count(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &features_json,
        )?;
        let mut gaps = Vec::new();
        if supports_truncated {
            gaps.push(format!("supporting evidence truncated at limit {limit}"));
        }
        if contradictions_truncated {
            gaps.push(format!("contradicting evidence truncated at limit {limit}"));
        }
        if unavailable > 0 {
            gaps.push(format!(
                "{unavailable} linked evidence record(s) are unavailable because their source or evidence was deleted"
            ));
        }
        let dossier = EvidenceDossier {
            claim,
            superseded_by,
            replaces,
            contested: !contradictions.is_empty(),
            complete: gaps.is_empty(),
            supports,
            contradictions,
            gaps,
        };
        enforce_read_page_limit("evidence dossier", &dossier)?;
        transaction.commit()?;
        Ok(dossier)
    }

    /// Compare what was believed under one exact `(subject, predicate)` at two
    /// bitemporal points.
    ///
    /// Read-only on one database snapshot. Claims use the same historical
    /// visibility rule as `search` with `as_of`: accepted or superseded, processed,
    /// their valid and recorded intervals contain the requested point, at least one
    /// visible supporting evidence link exists, and source feature flags require
    /// `enabled_features`. Tombstoned sources, deleted evidence, and retracted
    /// claims are excluded from both snapshots and from the diff sets; that
    /// limitation is reported in `limitations`. Snapshots are ordered newest
    /// recorded first and their evidence ID lists are capped by `limit`.
    /// `gained_*`/`lost_*` use the full matching claim and visible evidence sets,
    /// independent of `limit`. Evidence IDs are filtered by source and evidence
    /// timestamps because links carry no recorded timestamp. A no-match gap is
    /// reported when neither point has a visible matching claim. Responses over
    /// the 1,000,000-byte read page limit fail explicitly.
    pub fn temporal_compare(&self, input: TemporalCompareInput) -> Result<TemporalComparison> {
        require_scope(&input.tenant_id, &input.person_id)?;
        require_text("subject", &input.subject)?;
        require_text("predicate", &input.predicate)?;
        let limit = bounded_limit(input.limit);
        let features_json = serde_json::to_string(&input.enabled_features)?;
        let transaction = self.connection.unchecked_transaction()?;
        let connection: &Connection = &transaction;
        let (from, mut gaps) = temporal_snapshot(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.subject,
            &input.predicate,
            &input.from,
            &features_json,
            limit,
            "from",
        )?;
        let (to, to_gaps) = temporal_snapshot(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.subject,
            &input.predicate,
            &input.to,
            &features_json,
            limit,
            "to",
        )?;
        gaps.extend(to_gaps);
        let (from_claims, from_evidence) = temporal_membership(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.subject,
            &input.predicate,
            &input.from,
            &features_json,
        )?;
        let (to_claims, to_evidence) = temporal_membership(
            connection,
            &input.tenant_id,
            &input.person_id,
            &input.subject,
            &input.predicate,
            &input.to,
            &features_json,
        )?;
        if from_claims.is_empty() && to_claims.is_empty() {
            gaps.push("no matching claims at either point".to_owned());
        }
        let comparison = TemporalComparison {
            subject: input.subject,
            predicate: input.predicate,
            gained_claims: to_claims.difference(&from_claims).cloned().collect(),
            lost_claims: from_claims.difference(&to_claims).cloned().collect(),
            evidence_gained: to_evidence.difference(&from_evidence).cloned().collect(),
            evidence_lost: from_evidence.difference(&to_evidence).cloned().collect(),
            complete: gaps.is_empty(),
            gaps,
            limitations: vec![
                LINK_TIME_LIMITATION.to_owned(),
                DELETED_DATA_LIMITATION.to_owned(),
            ],
            from,
            to,
        };
        enforce_read_page_limit("temporal comparison", &comparison)?;
        transaction.commit()?;
        Ok(comparison)
    }
}

fn visible_support_exists(
    valid_param: Option<&str>,
    recorded_param: Option<&str>,
    feature_param: &str,
) -> String {
    let evidence_time = recorded_param
        .map(|recorded| format!(" AND support_e.recorded_at <= {recorded}"))
        .unwrap_or_default();
    let source_time = match (valid_param, recorded_param) {
        (Some(valid), Some(recorded)) => {
            format!(" AND support_s.captured_at <= {valid} AND support_s.recorded_at <= {recorded}")
        }
        _ => String::new(),
    };
    format!(
        "EXISTS (
    SELECT 1
    FROM claim_evidence support_ce
    JOIN evidence support_e ON support_e.id = support_ce.evidence_id AND support_e.tenant_id = support_ce.tenant_id AND support_e.person_id = support_ce.person_id
    JOIN sources support_s ON support_s.id = support_e.source_id AND support_s.tenant_id = support_e.tenant_id AND support_s.person_id = support_e.person_id
    WHERE support_ce.claim_id = c.id AND support_ce.tenant_id = c.tenant_id AND support_ce.person_id = c.person_id
      AND support_ce.relation = '\"supports\"'
      AND support_e.deleted_at IS NULL{evidence_time}
      AND support_s.deleted_at IS NULL{source_time}
      AND (support_s.feature_flag IS NULL OR support_s.feature_flag IN (SELECT value FROM json_each({feature_param})))
)"
    )
}

fn temporal_claim_filter() -> String {
    format!(
        "c.tenant_id = ?1 AND c.person_id = ?2 AND c.subject = ?3 AND c.predicate = ?4
         AND c.status IN ('accepted', 'superseded')
         AND c.processing_state = 'processed'
         AND c.valid_from <= ?5 AND (c.valid_until IS NULL OR c.valid_until > ?5)
         AND c.recorded_from <= ?6 AND (c.recorded_until IS NULL OR c.recorded_until > ?6)
         AND {}",
        visible_support_exists(Some("?5"), Some("?6"), "?7")
    )
}

fn read_claim(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    claim_id: &ClaimId,
    features_json: &str,
) -> Result<Claim> {
    connection
        .query_row(
            &format!(
                "SELECT c.subject, c.predicate, c.value, c.kind, c.valid_from, c.valid_until, c.recorded_from, c.recorded_until, c.status, c.tier, c.processing_state
                 FROM claims c
                 WHERE c.id = ?1 AND c.tenant_id = ?2 AND c.person_id = ?3
                   AND c.status IN ('accepted', 'superseded')
                   AND {}",
                visible_support_exists(None, None, "?4")
            ),
            params![claim_id.0, tenant_id.0, person_id.0, features_json],
            |row| claim_from_row(row, claim_id.clone(), tenant_id, person_id),
        )
        .optional()?
        .ok_or(Error::NotFound)
}

fn dossier_evidence(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    claim_id: &ClaimId,
    relation: &EvidenceRelation,
    features_json: &str,
    limit: u32,
) -> Result<(Vec<DossierEvidence>, bool)> {
    let relation_json = serde_json::to_string(relation)?;
    let mut statement = connection.prepare_cached(
        "SELECT ce.evidence_id, e.source_id, e.source_revision, ce.confidence_basis_points, e.quote, e.recorded_at, s.kind, s.captured_at, s.recorded_at
         FROM claim_evidence ce
         JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
         JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
         WHERE ce.tenant_id = ?1 AND ce.person_id = ?2 AND ce.claim_id = ?3 AND ce.relation = ?4
           AND e.deleted_at IS NULL AND s.deleted_at IS NULL
           AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?5)))
         ORDER BY ce.evidence_id
         LIMIT ?6",
    )?;
    let rows = statement.query_map(
        params![
            tenant_id.0,
            person_id.0,
            claim_id.0,
            relation_json,
            features_json,
            i64::from(limit) + 1
        ],
        |row| {
            let kind: String = row.get(6)?;
            let full_quote: String = row.get(4)?;
            let quote_truncated = full_quote.len() > MAX_EXCERPT_BYTES;
            Ok(DossierEvidence {
                evidence_id: EvidenceId(row.get(0)?),
                source_id: SourceId(row.get(1)?),
                source_revision: row.get(2)?,
                relation: relation.clone(),
                confidence_basis_points: row.get(3)?,
                quote: bounded_excerpt(full_quote),
                quote_truncated,
                recorded_at: row.get(5)?,
                source_kind: serde_json::from_str(&kind).map_err(sql_json_error)?,
                source_captured_at: row.get(7)?,
                source_recorded_at: row.get(8)?,
            })
        },
    )?;
    let mut items = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let truncated = items.len() > limit as usize;
    items.truncate(limit as usize);
    Ok((items, truncated))
}

fn unavailable_link_count(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    claim_id: &ClaimId,
    features_json: &str,
) -> Result<u64> {
    Ok(connection.query_row(
        "SELECT COUNT(*)
         FROM claim_evidence ce
         JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
         JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
         WHERE ce.tenant_id = ?1 AND ce.person_id = ?2 AND ce.claim_id = ?3
           AND (e.deleted_at IS NOT NULL OR s.deleted_at IS NOT NULL)
           AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?4)))",
        params![tenant_id.0, person_id.0, claim_id.0, features_json],
        |row| row.get(0),
    )?)
}

fn superseding_claims(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    claim_id: &ClaimId,
) -> Result<Vec<ClaimId>> {
    let mut statement = connection.prepare(
        "SELECT claim_id FROM corrections WHERE tenant_id = ?1 AND person_id = ?2 AND superseded_claim_id = ?3 ORDER BY recorded_at DESC, claim_id ASC",
    )?;
    let rows = statement.query_map(params![tenant_id.0, person_id.0, claim_id.0], |row| {
        Ok(ClaimId(row.get(0)?))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn replaced_claims(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    claim_id: &ClaimId,
) -> Result<Vec<ClaimId>> {
    let mut statement = connection.prepare(
        "SELECT superseded_claim_id FROM corrections WHERE tenant_id = ?1 AND person_id = ?2 AND claim_id = ?3 ORDER BY recorded_at DESC, superseded_claim_id ASC",
    )?;
    let rows = statement.query_map(params![tenant_id.0, person_id.0, claim_id.0], |row| {
        Ok(ClaimId(row.get(0)?))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

#[allow(clippy::too_many_arguments)]
fn temporal_snapshot(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    subject: &str,
    predicate: &str,
    query: &TemporalQuery,
    features_json: &str,
    limit: u32,
    label: &str,
) -> Result<(TemporalSnapshot, Vec<String>)> {
    let mut statement = connection.prepare(&format!(
        "SELECT c.subject, c.predicate, c.value, c.kind, c.valid_from, c.valid_until, c.recorded_from, c.recorded_until, c.status, c.tier, c.processing_state, c.id
         FROM claims c
         WHERE {}
         ORDER BY c.recorded_from DESC, c.id ASC
         LIMIT ?8",
        temporal_claim_filter()
    ))?;
    let rows = statement.query_map(
        params![
            tenant_id.0,
            person_id.0,
            subject,
            predicate,
            query.valid_at,
            query.recorded_at,
            features_json,
            i64::from(limit) + 1
        ],
        |row| {
            let id = ClaimId(row.get::<_, String>(11)?);
            claim_from_row(row, id, tenant_id, person_id)
        },
    )?;
    let mut claims = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let mut gaps = Vec::new();
    let claims_truncated = claims.len() > limit as usize;
    if claims_truncated {
        claims.truncate(limit as usize);
        gaps.push(format!(
            "{label} snapshot truncated at limit {limit}; more matching claims exist"
        ));
    }
    let mut evidence_truncated = false;
    let mut beliefs = Vec::with_capacity(claims.len());
    for claim in claims {
        let (support_evidence_ids, support_truncated) = temporal_evidence_ids(
            connection,
            tenant_id,
            person_id,
            &claim.id,
            query,
            &EvidenceRelation::Supports,
            features_json,
            limit,
        )?;
        let (contradiction_evidence_ids, contradiction_truncated) = temporal_evidence_ids(
            connection,
            tenant_id,
            person_id,
            &claim.id,
            query,
            &EvidenceRelation::Contradicts,
            features_json,
            limit,
        )?;
        evidence_truncated |= support_truncated || contradiction_truncated;
        beliefs.push(TemporalBelief {
            claim,
            support_evidence_ids,
            contradiction_evidence_ids,
        });
    }
    if evidence_truncated {
        gaps.push(format!(
            "{label} evidence lists truncated at limit {limit}; more linked evidence exists at that time"
        ));
    }
    Ok((
        TemporalSnapshot {
            valid_at: query.valid_at,
            recorded_at: query.recorded_at,
            beliefs,
            truncated: claims_truncated || evidence_truncated,
        },
        gaps,
    ))
}

#[allow(clippy::too_many_arguments)]
fn temporal_evidence_ids(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    claim_id: &ClaimId,
    query: &TemporalQuery,
    relation: &EvidenceRelation,
    features_json: &str,
    limit: u32,
) -> Result<(Vec<EvidenceId>, bool)> {
    let relation_json = serde_json::to_string(relation)?;
    let mut statement = connection.prepare_cached(
        "SELECT ce.evidence_id
         FROM claim_evidence ce
         JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
         JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
         WHERE ce.tenant_id = ?1 AND ce.person_id = ?2 AND ce.claim_id = ?3 AND ce.relation = ?4
           AND e.deleted_at IS NULL AND e.recorded_at <= ?5
           AND s.deleted_at IS NULL AND s.captured_at <= ?6 AND s.recorded_at <= ?5
           AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?7)))
         ORDER BY ce.evidence_id
         LIMIT ?8",
    )?;
    let rows = statement.query_map(
        params![
            tenant_id.0,
            person_id.0,
            claim_id.0,
            relation_json,
            query.recorded_at,
            query.valid_at,
            features_json,
            i64::from(limit) + 1
        ],
        |row| Ok(EvidenceId(row.get(0)?)),
    )?;
    let mut ids = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let truncated = ids.len() > limit as usize;
    ids.truncate(limit as usize);
    Ok((ids, truncated))
}

fn temporal_membership(
    connection: &Connection,
    tenant_id: &TenantId,
    person_id: &PersonId,
    subject: &str,
    predicate: &str,
    query: &TemporalQuery,
    features_json: &str,
) -> Result<(BTreeSet<ClaimId>, BTreeSet<EvidenceId>)> {
    let claim_filter = temporal_claim_filter();
    let mut claim_statement =
        connection.prepare(&format!("SELECT c.id FROM claims c WHERE {claim_filter}"))?;
    let claim_rows = claim_statement.query_map(
        params![
            tenant_id.0,
            person_id.0,
            subject,
            predicate,
            query.valid_at,
            query.recorded_at,
            features_json
        ],
        |row| Ok(ClaimId(row.get(0)?)),
    )?;
    let claims = claim_rows.collect::<std::result::Result<BTreeSet<_>, _>>()?;
    let mut evidence_statement = connection.prepare(&format!(
        "SELECT DISTINCT ce.evidence_id
         FROM claims c
         JOIN claim_evidence ce ON ce.claim_id = c.id AND ce.tenant_id = c.tenant_id AND ce.person_id = c.person_id
         JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
         JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
         WHERE {claim_filter}
           AND e.deleted_at IS NULL AND e.recorded_at <= ?6
           AND s.deleted_at IS NULL AND s.captured_at <= ?5 AND s.recorded_at <= ?6
           AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?7)))"
    ))?;
    let evidence_rows = evidence_statement.query_map(
        params![
            tenant_id.0,
            person_id.0,
            subject,
            predicate,
            query.valid_at,
            query.recorded_at,
            features_json
        ],
        |row| Ok(EvidenceId(row.get(0)?)),
    )?;
    let evidence = evidence_rows.collect::<std::result::Result<BTreeSet<_>, _>>()?;
    Ok((claims, evidence))
}

fn enforce_read_page_limit<T: Serialize>(label: &str, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value)?.len();
    if bytes > MAX_READ_PAGE_BYTES {
        return Err(Error::Invalid(format!(
            "{label} exceeds the {MAX_READ_PAGE_BYTES}-byte read page limit"
        )));
    }
    Ok(())
}
