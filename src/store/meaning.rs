use super::*;

/// Caller-proposed readings of one utterance. No selection means abstain.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meaning {
    pub speaker: String,
    pub readings: Vec<Reading>,
    pub selected: Option<usize>,
    pub context_evidence_id: Option<EvidenceId>,
    pub withdraws_claim_id: Option<ClaimId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    pub intent: Intent,
    pub paraphrase: String,
    pub temporal_scope: TemporalScope,
    pub commitment: Commitment,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Literal,
    Sarcasm,
    Joke,
    Figurative,
    Indirect,
    Hypothetical,
    Reported,
    Emotion,
    Uncertain,
    Retraction,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemporalScope {
    Current,
    Temporary,
    Past,
    Conditional,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Commitment {
    Assertion,
    Plan,
    None,
}

impl Meaning {
    pub(super) fn validate(&self) -> Result<()> {
        require_text("speaker", &self.speaker)?;
        if !(1..=8).contains(&self.readings.len())
            || self.selected.is_some_and(|i| i >= self.readings.len())
        {
            return Err(Error::Invalid(
                "meaning requires 1..8 readings and a valid selection or null".into(),
            ));
        }
        for reading in &self.readings {
            require_text("paraphrase", &reading.paraphrase)?;
        }
        if serde_json::to_vec(self)?.len() > 4096 {
            return Err(Error::Invalid("meaning exceeds 4096 bytes".into()));
        }
        if self.withdraws_claim_id.is_some()
            && !self.selected.is_some_and(|i| {
                let r = &self.readings[i];
                r.intent == Intent::Retraction
                    && r.temporal_scope == TemporalScope::Current
                    && r.commitment != Commitment::Plan
            })
        {
            return Err(Error::Invalid(
                "withdrawal requires a selected current retraction, never a plan".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn allows(&self, kind: &ClaimKind) -> bool {
        self.selected
            .and_then(|i| self.readings.get(i))
            .is_some_and(|r| {
                r.intent == Intent::Literal
                    && r.temporal_scope == TemporalScope::Current
                    && match kind {
                        ClaimKind::Task => r.commitment == Commitment::Plan,
                        _ => r.commitment == Commitment::Assertion,
                    }
            })
    }

    pub(super) fn check_context(&self, tx: &Transaction<'_>, input: &RememberInput) -> Result<()> {
        if let Some(id) = &self.context_evidence_id {
            tx.query_row("SELECT 1 FROM evidence e JOIN sources s ON s.id=e.source_id AND s.tenant_id=e.tenant_id AND s.person_id=e.person_id
                WHERE e.id=?1 AND e.tenant_id=?2 AND e.person_id=?3 AND e.deleted_at IS NULL AND s.deleted_at IS NULL
                AND e.recorded_at<=?4 AND s.recorded_at<=?4 AND s.captured_at<=?5 AND (s.feature_flag IS NULL OR s.feature_flag=?6)",
                params![id.0,input.tenant_id.0,input.person_id.0,input.recorded_at,input.captured_at,input.feature_flag], |_| Ok(())).optional()?.ok_or(Error::NotFound)?;
        }
        if let Some(id) = &self.withdraws_claim_id {
            tx.query_row(r#"SELECT 1 FROM claims c JOIN claim_evidence ce ON ce.claim_id=c.id AND ce.tenant_id=c.tenant_id AND ce.person_id=c.person_id
                JOIN evidence e ON e.id=ce.evidence_id AND e.tenant_id=c.tenant_id AND e.person_id=c.person_id
                JOIN sources s ON s.id=e.source_id AND s.tenant_id=c.tenant_id AND s.person_id=c.person_id
                WHERE c.id=?1 AND c.tenant_id=?2 AND c.person_id=?3 AND c.status='accepted' AND c.recorded_from<=?4
                AND ce.relation='"supports"' AND e.deleted_at IS NULL AND s.deleted_at IS NULL AND s.feature_flag IS NULL
                AND s.captured_at<=?7 AND s.recorded_at<=?4 AND e.recorded_at<=?4
                AND (s.origin_claim_id=c.id OR NOT EXISTS (SELECT 1 FROM sources original WHERE original.origin_claim_id=c.id))
                AND (s.meaning IS NULL OR json_extract(s.meaning,'$.speaker')=?5) AND ?6 IS NULL"#,
                params![id.0,input.tenant_id.0,input.person_id.0,input.recorded_at,self.speaker,input.feature_flag,input.captured_at], |_| Ok(())).optional()?.ok_or(Error::NotFound)?;
        }
        Ok(())
    }
}
