use super::retrieval::{MAX_EXCERPT_BYTES, bounded_excerpt};
use super::*;
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

const LINK_TIME_LIMITATION: &str = "claim evidence links have no recorded timestamp; evidence visibility is filtered by source and evidence timestamps only, so a later link to older evidence can appear in an earlier snapshot";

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
/// Deleted evidence, evidence from deleted sources, and feature-gated sources not
/// listed in `enabled_features` are never returned. Deleted links appear only as
/// an incompleteness gap; feature-gated links are omitted without a gap. `limit`
/// (default 10, maximum 100) caps each of `supports` and `contradictions`
/// independently, ordered by evidence ID. Responses over the 1,000,000-byte read
/// page limit fail explicitly.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct EvidenceDossier {
    pub claim: Claim,
    pub superseded_by: Option<ClaimId>,
    pub replaces: Option<ClaimId>,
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

/// One claim visible at a bitemporal point with its visible evidence IDs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TemporalBelief {
    pub claim: Claim,
    pub support_evidence_ids: Vec<EvidenceId>,
    pub contradiction_evidence_ids: Vec<EvidenceId>,
}

/// Beliefs observed at one `(valid_at, recorded_at)` point.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TemporalSnapshot {
    pub valid_at: Timestamp,
    pub recorded_at: Timestamp,
    pub beliefs: Vec<TemporalBelief>,
    pub truncated: bool,
}

/// Difference between beliefs and visible evidence at two bitemporal points.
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
    /// This is a read-only evidence view. It does not change claim status,
    /// adjudicate contradictions, record exposure statistics, or expose deleted
    /// evidence. Deleted and limit-omitted links are reported through `gaps`.
    pub fn evidence_dossier(&self, input: EvidenceDossierInput) -> Result<EvidenceDossier> {
        require_scope(&input.tenant_id, &input.person_id)?;
        let limit = bounded_limit(input.limit);
        let features_json = serde_json::to_string(&input.enabled_features)?;
        let claim = self.read_claim(
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &features_json,
        )?;
        let (supports, supports_truncated) = self.dossier_evidence(
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &EvidenceRelation::Supports,
            &features_json,
            limit,
        )?;
        let (contradictions, contradictions_truncated) = self.dossier_evidence(
            &input.tenant_id,
            &input.person_id,
            &input.claim_id,
            &EvidenceRelation::Contradicts,
            &features_json,
            limit,
        )?;
        let superseded_by =
            self.superseding_claim(&input.tenant_id, &input.person_id, &input.claim_id)?;
        let replaces = self.replaced_claim(&input.tenant_id, &input.person_id, &input.claim_id)?;
        let unavailable: u64 = self.connection.query_row(
            "SELECT COUNT(*)
             FROM claim_evidence ce
             JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
             JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
             WHERE ce.tenant_id = ?1 AND ce.person_id = ?2 AND ce.claim_id = ?3
               AND (e.deleted_at IS NOT NULL OR s.deleted_at IS NOT NULL)
               AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?4)))",
            params![
                input.tenant_id.0,
                input.person_id.0,
                input.claim_id.0,
                features_json
            ],
            |row| row.get(0),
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
        Ok(dossier)
    }

    /// Compare what was believed under one exact `(subject, predicate)` at two
    /// bitemporal points.
    ///
    /// Read-only and bounded. Claims use the same historical visibility rule as
    /// `search` with `as_of`: accepted or superseded, processed, their valid and
    /// recorded intervals contain the requested point, at least one visible
    /// supporting evidence link exists, and source feature flags require
    /// `enabled_features`. Snapshots are ordered newest recorded first. Evidence
    /// IDs are filtered by source and evidence timestamps because links carry no
    /// recorded timestamp. Responses over the 1,000,000-byte read page limit fail
    /// explicitly.
    pub fn temporal_compare(&self, input: TemporalCompareInput) -> Result<TemporalComparison> {
        require_scope(&input.tenant_id, &input.person_id)?;
        require_text("subject", &input.subject)?;
        require_text("predicate", &input.predicate)?;
        let limit = bounded_limit(input.limit);
        let features_json = serde_json::to_string(&input.enabled_features)?;
        let (from, mut gaps) = self.temporal_snapshot(
            &input.tenant_id,
            &input.person_id,
            &input.subject,
            &input.predicate,
            &input.from,
            &features_json,
            limit,
            "from",
        )?;
        let (to, to_gaps) = self.temporal_snapshot(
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
        let from_claims = from
            .beliefs
            .iter()
            .map(|belief| belief.claim.id.clone())
            .collect::<BTreeSet<_>>();
        let to_claims = to
            .beliefs
            .iter()
            .map(|belief| belief.claim.id.clone())
            .collect::<BTreeSet<_>>();
        let from_evidence = from
            .beliefs
            .iter()
            .flat_map(|belief| {
                belief
                    .support_evidence_ids
                    .iter()
                    .chain(belief.contradiction_evidence_ids.iter())
                    .cloned()
            })
            .collect::<BTreeSet<_>>();
        let to_evidence = to
            .beliefs
            .iter()
            .flat_map(|belief| {
                belief
                    .support_evidence_ids
                    .iter()
                    .chain(belief.contradiction_evidence_ids.iter())
                    .cloned()
            })
            .collect::<BTreeSet<_>>();
        let comparison = TemporalComparison {
            subject: input.subject,
            predicate: input.predicate,
            gained_claims: to_claims.difference(&from_claims).cloned().collect(),
            lost_claims: from_claims.difference(&to_claims).cloned().collect(),
            evidence_gained: to_evidence.difference(&from_evidence).cloned().collect(),
            evidence_lost: from_evidence.difference(&to_evidence).cloned().collect(),
            complete: gaps.is_empty(),
            gaps,
            limitations: vec![LINK_TIME_LIMITATION.to_owned()],
            from,
            to,
        };
        enforce_read_page_limit("temporal comparison", &comparison)?;
        Ok(comparison)
    }

    fn read_claim(
        &self,
        tenant_id: &TenantId,
        person_id: &PersonId,
        claim_id: &ClaimId,
        features_json: &str,
    ) -> Result<Claim> {
        self.connection
            .query_row(
                "SELECT c.subject, c.predicate, c.value, c.kind, c.valid_from, c.valid_until, c.recorded_from, c.recorded_until, c.status, c.tier, c.processing_state
                 FROM claims c
                 WHERE c.id = ?1 AND c.tenant_id = ?2 AND c.person_id = ?3
                   AND c.status IN ('accepted', 'superseded')
                   AND EXISTS (
                       SELECT 1
                       FROM claim_evidence ce
                       JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
                       JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
                       WHERE ce.claim_id = c.id AND ce.tenant_id = c.tenant_id AND ce.person_id = c.person_id
                         AND ce.relation = '\"supports\"'
                         AND e.deleted_at IS NULL AND s.deleted_at IS NULL
                         AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?4)))
                   )",
                params![claim_id.0, tenant_id.0, person_id.0, features_json],
                |row| decode_claim_row(row, claim_id.clone(), tenant_id, person_id),
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    #[allow(clippy::too_many_arguments)]
    fn dossier_evidence(
        &self,
        tenant_id: &TenantId,
        person_id: &PersonId,
        claim_id: &ClaimId,
        relation: &EvidenceRelation,
        features_json: &str,
        limit: u32,
    ) -> Result<(Vec<DossierEvidence>, bool)> {
        let relation_json = serde_json::to_string(relation)?;
        let mut statement = self.connection.prepare_cached(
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

    fn superseding_claim(
        &self,
        tenant_id: &TenantId,
        person_id: &PersonId,
        claim_id: &ClaimId,
    ) -> Result<Option<ClaimId>> {
        Ok(self
            .connection
            .query_row(
                "SELECT claim_id FROM corrections WHERE tenant_id = ?1 AND person_id = ?2 AND superseded_claim_id = ?3 ORDER BY recorded_at DESC, claim_id DESC LIMIT 1",
                params![tenant_id.0, person_id.0, claim_id.0],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(ClaimId))
    }

    fn replaced_claim(
        &self,
        tenant_id: &TenantId,
        person_id: &PersonId,
        claim_id: &ClaimId,
    ) -> Result<Option<ClaimId>> {
        Ok(self
            .connection
            .query_row(
                "SELECT superseded_claim_id FROM corrections WHERE tenant_id = ?1 AND person_id = ?2 AND claim_id = ?3 ORDER BY recorded_at DESC, superseded_claim_id DESC LIMIT 1",
                params![tenant_id.0, person_id.0, claim_id.0],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(ClaimId))
    }

    #[allow(clippy::too_many_arguments)]
    fn temporal_snapshot(
        &self,
        tenant_id: &TenantId,
        person_id: &PersonId,
        subject: &str,
        predicate: &str,
        query: &TemporalQuery,
        features_json: &str,
        limit: u32,
        label: &str,
    ) -> Result<(TemporalSnapshot, Vec<String>)> {
        let mut statement = self.connection.prepare(
            "SELECT c.subject, c.predicate, c.value, c.kind, c.valid_from, c.valid_until, c.recorded_from, c.recorded_until, c.status, c.tier, c.processing_state, c.id
             FROM claims c
             WHERE c.tenant_id = ?1 AND c.person_id = ?2 AND c.subject = ?3 AND c.predicate = ?4
               AND c.status IN ('accepted', 'superseded')
               AND c.processing_state = 'processed'
               AND c.valid_from <= ?5 AND (c.valid_until IS NULL OR c.valid_until > ?5)
               AND c.recorded_from <= ?6 AND (c.recorded_until IS NULL OR c.recorded_until > ?6)
               AND EXISTS (
                   SELECT 1
                   FROM claim_evidence ce
                   JOIN evidence e ON e.id = ce.evidence_id AND e.tenant_id = ce.tenant_id AND e.person_id = ce.person_id
                   JOIN sources s ON s.id = e.source_id AND s.tenant_id = e.tenant_id AND s.person_id = e.person_id
                   WHERE ce.claim_id = c.id AND ce.tenant_id = c.tenant_id AND ce.person_id = c.person_id
                     AND ce.relation = '\"supports\"'
                     AND e.deleted_at IS NULL AND e.recorded_at <= ?6
                     AND s.deleted_at IS NULL AND s.captured_at <= ?5 AND s.recorded_at <= ?6
                     AND (s.feature_flag IS NULL OR s.feature_flag IN (SELECT value FROM json_each(?7)))
               )
             ORDER BY c.recorded_from DESC, c.id ASC
             LIMIT ?8",
        )?;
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
                decode_claim_row(row, id, tenant_id, person_id)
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
            let (support_evidence_ids, support_truncated) = self.temporal_evidence_ids(
                tenant_id,
                person_id,
                &claim.id,
                query,
                &EvidenceRelation::Supports,
                features_json,
                limit,
            )?;
            let (contradiction_evidence_ids, contradiction_truncated) = self
                .temporal_evidence_ids(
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
        &self,
        tenant_id: &TenantId,
        person_id: &PersonId,
        claim_id: &ClaimId,
        query: &TemporalQuery,
        relation: &EvidenceRelation,
        features_json: &str,
        limit: u32,
    ) -> Result<(Vec<EvidenceId>, bool)> {
        let relation_json = serde_json::to_string(relation)?;
        let mut statement = self.connection.prepare_cached(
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

fn decode_claim_row(
    row: &rusqlite::Row<'_>,
    id: ClaimId,
    tenant_id: &TenantId,
    person_id: &PersonId,
) -> rusqlite::Result<Claim> {
    let kind: String = row.get(3)?;
    let status: String = row.get(8)?;
    let tier: String = row.get(9)?;
    let processing_state: String = row.get(10)?;
    Ok(Claim {
        id,
        tenant_id: tenant_id.clone(),
        person_id: person_id.clone(),
        subject: row.get(0)?,
        predicate: row.get(1)?,
        value: row.get(2)?,
        kind: serde_json::from_str(&format!("\"{kind}\"")).map_err(sql_json_error)?,
        valid_time: crate::TimeRange {
            from: row.get(4)?,
            until: row.get(5)?,
        },
        recorded_time: crate::TimeRange {
            from: row.get(6)?,
            until: row.get(7)?,
        },
        status: serde_json::from_str(&format!("\"{status}\"")).map_err(sql_json_error)?,
        tier: serde_json::from_str(&format!("\"{tier}\"")).map_err(sql_json_error)?,
        processing_state: serde_json::from_str(&format!("\"{processing_state}\""))
            .map_err(sql_json_error)?,
    })
}
