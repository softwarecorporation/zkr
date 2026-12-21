use super::*;

fn database() -> MemoryDb {
    MemoryDb::open(":memory:").unwrap()
}

fn link(
    db: &mut MemoryDb,
    claim_id: &ClaimId,
    evidence_id: &EvidenceId,
    relation: EvidenceRelation,
    confidence_basis_points: u16,
) {
    db.link_claim_evidence(ClaimEvidence {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        claim_id: claim_id.clone(),
        evidence_id: evidence_id.clone(),
        relation,
        confidence_basis_points,
    })
    .unwrap();
}

fn dossier(db: &MemoryDb, claim_id: &ClaimId, limit: u32) -> EvidenceDossier {
    db.evidence_dossier(EvidenceDossierInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        claim_id: claim_id.clone(),
        limit,
        enabled_features: Vec::new(),
    })
    .unwrap()
}

fn compare(
    db: &MemoryDb,
    from: TemporalQuery,
    to: TemporalQuery,
    limit: u32,
) -> TemporalComparison {
    db.temporal_compare(TemporalCompareInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        subject: "Sam".into(),
        predicate: "employer".into(),
        from,
        to,
        limit,
        enabled_features: Vec::new(),
    })
    .unwrap()
}

#[test]
fn dossier_lists_visible_support_contradiction_and_metadata() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let extra_support = db
        .remember(remember_raw("a", "sam", "An older note also says Acme"))
        .unwrap();
    let contradiction = db
        .remember(remember_raw("a", "sam", "A rumor says Initech"))
        .unwrap();
    link(
        &mut db,
        &claim_id,
        &extra_support.evidence_id,
        EvidenceRelation::Supports,
        7_000,
    );
    link(
        &mut db,
        &claim_id,
        &contradiction.evidence_id,
        EvidenceRelation::Contradicts,
        2_500,
    );

    let dossier = dossier(&db, &claim_id, 0);
    assert_eq!(dossier.claim.id, claim_id);
    assert_eq!(dossier.claim.value, "Acme");
    assert!(dossier.superseded_by.is_empty());
    assert!(dossier.replaces.is_empty());
    assert!(dossier.contested);
    assert!(dossier.complete);
    assert!(dossier.gaps.is_empty());
    assert_eq!(dossier.supports.len(), 2);
    assert_eq!(dossier.contradictions.len(), 1);

    let mut expected_supports = vec![
        remembered.evidence_id.clone(),
        extra_support.evidence_id.clone(),
    ];
    expected_supports.sort();
    let actual_supports = dossier
        .supports
        .iter()
        .map(|item| item.evidence_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(actual_supports, expected_supports);
    for item in &dossier.supports {
        assert_eq!(item.relation, EvidenceRelation::Supports);
        assert_eq!(item.source_revision, 1);
        assert_eq!(item.recorded_at, 10);
        assert_eq!(item.source_kind, SourceKind::Conversation);
        assert_eq!(item.source_captured_at, 10);
        assert_eq!(item.source_recorded_at, 10);
    }
    let origin = dossier
        .supports
        .iter()
        .find(|item| item.evidence_id == remembered.evidence_id)
        .unwrap();
    assert_eq!(origin.source_id, remembered.source_id);
    assert_eq!(origin.confidence_basis_points, 10_000);
    assert_eq!(origin.quote, "Sam works at Acme");
    let added = dossier
        .supports
        .iter()
        .find(|item| item.evidence_id == extra_support.evidence_id)
        .unwrap();
    assert_eq!(added.confidence_basis_points, 7_000);
    let contradiction_item = &dossier.contradictions[0];
    assert_eq!(contradiction_item.evidence_id, contradiction.evidence_id);
    assert_eq!(contradiction_item.relation, EvidenceRelation::Contradicts);
    assert_eq!(contradiction_item.confidence_basis_points, 2_500);
    assert_eq!(contradiction_item.quote, "A rumor says Initech");
}

#[test]
fn dossier_reports_correction_lineage_without_changing_claims() {
    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let old_claim_id = db.remember(first).unwrap().claim_id.unwrap();
    let corrected = db
        .correct(CorrectInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: old_claim_id.clone(),
            text: "Sam works at Beta".into(),
            value: "Beta".into(),
            valid_at: 15,
            recorded_at: 20,
        })
        .unwrap();

    let old = dossier(&db, &old_claim_id, 10);
    assert_eq!(old.claim.status, ClaimStatus::Superseded);
    assert_eq!(old.claim.valid_time.until, Some(15));
    assert_eq!(old.claim.recorded_time.until, Some(20));
    assert_eq!(old.superseded_by, vec![corrected.claim_id.clone()]);
    assert!(old.replaces.is_empty());
    assert_eq!(old.supports.len(), 1);
    assert!(old.contradictions.is_empty());
    assert!(!old.contested);
    assert!(old.complete);

    let new = dossier(&db, &corrected.claim_id, 10);
    assert_eq!(new.claim.status, ClaimStatus::Accepted);
    assert_eq!(new.claim.value, "Beta");
    assert!(new.superseded_by.is_empty());
    assert_eq!(new.replaces, vec![old_claim_id]);
    assert_eq!(new.supports.len(), 1);
    assert_eq!(new.supports[0].evidence_id, corrected.evidence_id);
    assert_eq!(new.supports[0].quote, "Sam works at Beta");
    assert!(new.complete);
}

#[test]
fn dossier_never_returns_deleted_evidence_and_reports_the_gap() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let contradiction = db
        .remember(remember_raw("a", "sam", "SECRET OLD CONTRADICTION"))
        .unwrap();
    link(
        &mut db,
        &claim_id,
        &contradiction.evidence_id,
        EvidenceRelation::Contradicts,
        5_000,
    );
    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: contradiction.source_id.clone(),
        deleted_at: 11,
    })
    .unwrap();

    let result = dossier(&db, &claim_id, 10);
    assert_eq!(result.claim.status, ClaimStatus::Accepted);
    assert_eq!(result.supports.len(), 1);
    assert!(result.contradictions.is_empty());
    assert!(!result.contested);
    assert!(!result.complete);
    assert_eq!(result.gaps.len(), 1);
    assert!(result.gaps[0].contains("1 linked evidence record(s) are unavailable"));
    let encoded = serde_json::to_string(&result).unwrap();
    assert!(!encoded.contains("SECRET OLD CONTRADICTION"));
    assert!(!encoded.contains(&contradiction.source_id.0));
}

#[test]
fn dossier_truncates_each_relation_and_bounds_quotes() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let long_text = "x".repeat(5_000);
    let long_support = db.remember(remember_raw("a", "sam", &long_text)).unwrap();
    let second_support = db
        .remember(remember_raw("a", "sam", "Second support"))
        .unwrap();
    let first_contradiction = db
        .remember(remember_raw("a", "sam", "First contradiction"))
        .unwrap();
    let second_contradiction = db
        .remember(remember_raw("a", "sam", "Second contradiction"))
        .unwrap();
    for evidence in [&long_support.evidence_id, &second_support.evidence_id] {
        link(
            &mut db,
            &claim_id,
            evidence,
            EvidenceRelation::Supports,
            5_000,
        );
    }
    for evidence in [
        &first_contradiction.evidence_id,
        &second_contradiction.evidence_id,
    ] {
        link(
            &mut db,
            &claim_id,
            evidence,
            EvidenceRelation::Contradicts,
            5_000,
        );
    }

    let result = dossier(&db, &claim_id, 1);
    assert_eq!(result.supports.len(), 1);
    assert_eq!(result.contradictions.len(), 1);
    assert!(result.contested);
    assert!(!result.complete);
    assert_eq!(result.gaps.len(), 2);
    assert_eq!(result.gaps[0], "supporting evidence truncated at limit 1");
    assert_eq!(
        result.gaps[1],
        "contradicting evidence truncated at limit 1"
    );
    let mut expected_supports = [
        remembered.evidence_id.clone(),
        long_support.evidence_id.clone(),
        second_support.evidence_id.clone(),
    ];
    expected_supports.sort();
    assert_eq!(result.supports[0].evidence_id, expected_supports[0]);

    let capped = dossier(&db, &claim_id, 10);
    let long = capped
        .supports
        .iter()
        .find(|item| item.evidence_id == long_support.evidence_id)
        .unwrap();
    assert_eq!(long.quote.len(), 4096);
    assert!(long.quote.capacity() <= 4096);
    assert!(long.quote_truncated);
    let short = capped
        .supports
        .iter()
        .find(|item| item.evidence_id == remembered.evidence_id)
        .unwrap();
    assert!(!short.quote_truncated);
}

#[test]
fn dossier_is_scoped_and_not_found_for_unknown_or_foreign_claims() {
    let mut db = database();
    let claim_id = db
        .remember(remember("a", "sam", "Acme"))
        .unwrap()
        .claim_id
        .unwrap();
    assert!(matches!(
        db.evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: ClaimId("missing".into()),
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        db.evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("b".into()),
            person_id: PersonId("sam".into()),
            claim_id: claim_id.clone(),
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        db.evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("other".into()),
            claim_id,
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::NotFound)
    ));
}

#[test]
fn temporal_compare_reports_gained_and_lost_beliefs_and_evidence() {
    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let remembered = db.remember(first).unwrap();
    let old_claim_id = remembered.claim_id.unwrap();
    let corrected = db
        .correct(CorrectInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: old_claim_id.clone(),
            text: "Sam works at Beta".into(),
            value: "Beta".into(),
            valid_at: 15,
            recorded_at: 20,
        })
        .unwrap();

    let result = compare(
        &db,
        TemporalQuery {
            valid_at: 5,
            recorded_at: 10,
        },
        TemporalQuery {
            valid_at: 16,
            recorded_at: 25,
        },
        10,
    );
    assert!(result.complete);
    assert!(result.gaps.is_empty());
    assert_eq!(result.limitations.len(), 2);
    assert!(result.limitations[0].contains("no recorded timestamp"));
    assert!(result.limitations[1].contains("deleted evidence"));
    assert_eq!(result.from.beliefs.len(), 1);
    assert_eq!(result.from.beliefs[0].claim.id, old_claim_id);
    assert_eq!(result.from.beliefs[0].claim.value, "Acme");
    assert_eq!(
        result.from.beliefs[0].support_evidence_ids,
        vec![remembered.evidence_id.clone()]
    );
    assert!(result.from.beliefs[0].contradiction_evidence_ids.is_empty());
    assert_eq!(result.to.beliefs.len(), 1);
    assert_eq!(result.to.beliefs[0].claim.id, corrected.claim_id);
    assert_eq!(result.to.beliefs[0].claim.value, "Beta");
    assert_eq!(
        result.to.beliefs[0].support_evidence_ids,
        vec![corrected.evidence_id.clone()]
    );
    assert_eq!(result.gained_claims, vec![corrected.claim_id.clone()]);
    assert_eq!(result.lost_claims, vec![old_claim_id.clone()]);
    assert_eq!(result.evidence_gained, vec![corrected.evidence_id.clone()]);
    assert_eq!(result.evidence_lost, vec![remembered.evidence_id.clone()]);
    assert!(!result.from.truncated);
    assert!(!result.to.truncated);

    let same = compare(
        &db,
        TemporalQuery {
            valid_at: 5,
            recorded_at: 10,
        },
        TemporalQuery {
            valid_at: 5,
            recorded_at: 10,
        },
        10,
    );
    assert!(same.gained_claims.is_empty());
    assert!(same.lost_claims.is_empty());
    assert!(same.evidence_gained.is_empty());
    assert!(same.evidence_lost.is_empty());

    let before = compare(
        &db,
        TemporalQuery {
            valid_at: 0,
            recorded_at: 5,
        },
        TemporalQuery {
            valid_at: 5,
            recorded_at: 10,
        },
        10,
    );
    assert!(before.from.beliefs.is_empty());
    assert_eq!(before.gained_claims, vec![old_claim_id]);
    assert_eq!(before.evidence_gained, vec![remembered.evidence_id]);
    assert!(before.lost_claims.is_empty());
}

#[test]
fn temporal_compare_lists_contradictions_and_never_revives_deleted_evidence() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let contradiction = db
        .remember(remember_raw("a", "sam", "Old contradictory note"))
        .unwrap();
    link(
        &mut db,
        &claim_id,
        &contradiction.evidence_id,
        EvidenceRelation::Contradicts,
        5_000,
    );
    let active = compare(
        &db,
        TemporalQuery {
            valid_at: 10,
            recorded_at: 10,
        },
        TemporalQuery {
            valid_at: 10,
            recorded_at: 10,
        },
        10,
    );
    assert_eq!(
        active.from.beliefs[0].contradiction_evidence_ids,
        vec![contradiction.evidence_id.clone()]
    );
    assert_eq!(
        active.to.beliefs[0].contradiction_evidence_ids,
        vec![contradiction.evidence_id.clone()]
    );

    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: contradiction.source_id.clone(),
        deleted_at: 11,
    })
    .unwrap();
    let after_deletion = compare(
        &db,
        TemporalQuery {
            valid_at: 10,
            recorded_at: 10,
        },
        TemporalQuery {
            valid_at: 10,
            recorded_at: 12,
        },
        10,
    );
    assert!(
        after_deletion.from.beliefs[0]
            .contradiction_evidence_ids
            .is_empty()
    );
    assert!(
        after_deletion.to.beliefs[0]
            .contradiction_evidence_ids
            .is_empty()
    );
    assert!(after_deletion.evidence_lost.is_empty());
}

#[test]
fn temporal_compare_honors_scope_exact_identifiers_and_bounds() {
    let mut db = database();
    let _first = db.remember(remember("a", "sam", "Acme")).unwrap();
    let _second = db.remember(remember("a", "sam", "Initech")).unwrap();
    let point = TemporalQuery {
        valid_at: 10,
        recorded_at: 10,
    };
    let bounded = compare(&db, point.clone(), point.clone(), 1);
    assert_eq!(bounded.from.beliefs.len(), 1);
    assert_eq!(bounded.to.beliefs.len(), 1);
    assert!(bounded.from.truncated);
    assert!(bounded.to.truncated);
    assert!(!bounded.complete);
    assert_eq!(
        bounded.gaps,
        vec![
            "from snapshot truncated at limit 1; more matching claims exist",
            "to snapshot truncated at limit 1; more matching claims exist"
        ]
    );
    assert!(bounded.gained_claims.is_empty());
    assert!(bounded.lost_claims.is_empty());

    let mut evidence_db = database();
    let claimed = evidence_db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = claimed.claim_id.unwrap();
    let support = evidence_db
        .remember(remember_raw("a", "sam", "Second supporting note"))
        .unwrap();
    link(
        &mut evidence_db,
        &claim_id,
        &support.evidence_id,
        EvidenceRelation::Supports,
        5_000,
    );
    let evidence_bounded = compare(&evidence_db, point.clone(), point.clone(), 1);
    assert_eq!(
        evidence_bounded.from.beliefs[0].support_evidence_ids.len(),
        1
    );
    assert!(!evidence_bounded.complete);
    assert!(
        evidence_bounded
            .gaps
            .iter()
            .any(|gap| gap.contains("evidence lists truncated at limit 1"))
    );

    for query in [("b", "sam"), ("a", "other")] {
        let scoped = db
            .temporal_compare(TemporalCompareInput {
                tenant_id: TenantId(query.0.into()),
                person_id: PersonId(query.1.into()),
                subject: "Sam".into(),
                predicate: "employer".into(),
                from: point.clone(),
                to: point.clone(),
                limit: 10,
                enabled_features: Vec::new(),
            })
            .unwrap();
        assert!(scoped.from.beliefs.is_empty());
        assert!(scoped.to.beliefs.is_empty());
    }
    let other_predicate = db
        .temporal_compare(TemporalCompareInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            subject: "sam".into(),
            predicate: "employer".into(),
            from: point.clone(),
            to: point.clone(),
            limit: 10,
            enabled_features: Vec::new(),
        })
        .unwrap();
    assert!(other_predicate.from.beliefs.is_empty());
    assert!(matches!(
        db.temporal_compare(TemporalCompareInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            subject: " ".into(),
            predicate: "employer".into(),
            from: point.clone(),
            to: point,
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn temporal_compare_exposes_the_late_link_limitation() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let linked_later = db
        .remember(remember_raw("a", "sam", "Old note linked later"))
        .unwrap();
    link(
        &mut db,
        &claim_id,
        &linked_later.evidence_id,
        EvidenceRelation::Supports,
        5_000,
    );
    let point = TemporalQuery {
        valid_at: 10,
        recorded_at: 10,
    };
    let snapshot = compare(&db, point.clone(), point, 10);
    assert!(
        snapshot.from.beliefs[0]
            .support_evidence_ids
            .contains(&linked_later.evidence_id)
    );
    assert_eq!(snapshot.limitations.len(), 2);
    assert!(snapshot.limitations[0].contains("no recorded timestamp"));
    assert!(snapshot.limitations[1].contains("deleted evidence"));
}

#[test]
fn dossier_hides_retracted_claims_after_deleting_their_only_support() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: remembered.source_id,
        deleted_at: 11,
    })
    .unwrap();
    assert!(matches!(
        db.evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id,
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::NotFound)
    ));
    let point = TemporalQuery {
        valid_at: 5,
        recorded_at: 12,
    };
    let result = compare(&db, point.clone(), point, 10);
    assert!(result.from.beliefs.is_empty());
    assert!(result.to.beliefs.is_empty());
}

#[test]
fn dossier_hides_superseded_claim_without_visible_support() {
    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let remembered = db.remember(first).unwrap();
    let old_claim_id = remembered.claim_id.unwrap();
    let corrected = db
        .correct(CorrectInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: old_claim_id.clone(),
            text: "Sam works at Beta".into(),
            value: "Beta".into(),
            valid_at: 15,
            recorded_at: 20,
        })
        .unwrap();
    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: remembered.source_id,
        deleted_at: 21,
    })
    .unwrap();
    assert!(matches!(
        db.evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: old_claim_id.clone(),
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::NotFound)
    ));
    let new = dossier(&db, &corrected.claim_id, 10);
    assert_eq!(new.replaces, vec![old_claim_id]);
    assert!(new.complete);
}

#[test]
fn feature_flags_gate_dossiers_and_temporal_compare() {
    let mut db = database();
    let mut input = remember("a", "sam", "alpha");
    input.feature_flag = Some("personality".into());
    let flagged = db.remember(input).unwrap();
    let claim_id = flagged.claim_id.unwrap();
    assert!(matches!(
        db.evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: claim_id.clone(),
            limit: 10,
            enabled_features: Vec::new(),
        }),
        Err(Error::NotFound)
    ));
    let visible_dossier = db
        .evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id,
            limit: 10,
            enabled_features: vec!["personality".into()],
        })
        .unwrap();
    assert_eq!(visible_dossier.supports.len(), 1);
    assert_eq!(visible_dossier.supports[0].quote, "Sam works at alpha");

    let point = TemporalQuery {
        valid_at: 10,
        recorded_at: 10,
    };
    let hidden = compare(&db, point.clone(), point.clone(), 10);
    assert!(hidden.from.beliefs.is_empty());
    assert!(hidden.to.beliefs.is_empty());
    let visible = db
        .temporal_compare(TemporalCompareInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            subject: "Sam".into(),
            predicate: "employer".into(),
            from: point.clone(),
            to: point,
            limit: 10,
            enabled_features: vec!["personality".into()],
        })
        .unwrap();
    assert_eq!(visible.to.beliefs.len(), 1);
    assert_eq!(
        visible.to.beliefs[0].support_evidence_ids,
        vec![flagged.evidence_id]
    );

    let other_claim = db
        .remember(remember("a", "sam", "Gamma"))
        .unwrap()
        .claim_id
        .unwrap();
    let mut contradiction = remember_raw("a", "sam", "Hidden contradiction");
    contradiction.feature_flag = Some("personality".into());
    let flagged_contradiction = db.remember(contradiction).unwrap();
    link(
        &mut db,
        &other_claim,
        &flagged_contradiction.evidence_id,
        EvidenceRelation::Contradicts,
        5_000,
    );
    let gated = dossier(&db, &other_claim, 10);
    assert!(gated.contradictions.is_empty());
    assert!(!gated.contested);
    assert!(gated.complete);
    let ungated = db
        .evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: other_claim,
            limit: 10,
            enabled_features: vec!["personality".into()],
        })
        .unwrap();
    assert_eq!(ungated.contradictions.len(), 1);
    assert!(ungated.contested);
    assert!(ungated.complete);
}

#[test]
fn temporal_compare_filters_evidence_and_sources_by_time() {
    let mut db = database();
    let mut base = remember("a", "sam", "Acme");
    base.captured_at = 0;
    base.recorded_at = 10;
    base.claim.as_mut().unwrap().valid_from = 0;
    let remembered = db.remember(base).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let mut later = remember_raw("a", "sam", "Later supporting note");
    later.captured_at = 30;
    later.recorded_at = 30;
    let later_evidence = db.remember(later).unwrap();
    link(
        &mut db,
        &claim_id,
        &later_evidence.evidence_id,
        EvidenceRelation::Supports,
        5_000,
    );
    let early_point = TemporalQuery {
        valid_at: 5,
        recorded_at: 15,
    };
    let early = compare(&db, early_point.clone(), early_point, 10);
    assert_eq!(early.from.beliefs.len(), 1);
    assert_eq!(
        early.from.beliefs[0].support_evidence_ids,
        vec![remembered.evidence_id.clone()]
    );
    let late_point = TemporalQuery {
        valid_at: 35,
        recorded_at: 35,
    };
    let late = compare(&db, late_point.clone(), late_point, 10);
    let mut ids = late.from.beliefs[0].support_evidence_ids.clone();
    ids.sort();
    let mut expected = vec![remembered.evidence_id, later_evidence.evidence_id];
    expected.sort();
    assert_eq!(ids, expected);

    let mut other_db = database();
    let mut observed = remember("a", "sam", "Observed later");
    observed.captured_at = 20;
    observed.recorded_at = 20;
    observed.claim.as_mut().unwrap().valid_from = 0;
    other_db.remember(observed).unwrap();
    let hidden = TemporalQuery {
        valid_at: 5,
        recorded_at: 25,
    };
    let hidden_result = compare(&other_db, hidden.clone(), hidden, 10);
    assert!(hidden_result.from.beliefs.is_empty());
    let shown = TemporalQuery {
        valid_at: 21,
        recorded_at: 25,
    };
    let shown_result = compare(&other_db, shown.clone(), shown, 10);
    assert_eq!(shown_result.from.beliefs.len(), 1);
}

#[test]
fn temporal_compare_returns_newest_recorded_claims_first() {
    let mut db = database();
    let mut old = remember("a", "sam", "Old");
    old.captured_at = 0;
    old.recorded_at = 5;
    old.claim.as_mut().unwrap().valid_from = 0;
    db.remember(old).unwrap();
    let mut new = remember("a", "sam", "New");
    new.captured_at = 50;
    new.recorded_at = 50;
    new.claim.as_mut().unwrap().valid_from = 0;
    let new_claim = db.remember(new).unwrap().claim_id.unwrap();
    let point = TemporalQuery {
        valid_at: 60,
        recorded_at: 60,
    };
    let result = compare(&db, point.clone(), point, 1);
    assert_eq!(result.from.beliefs.len(), 1);
    assert_eq!(result.from.beliefs[0].claim.id, new_claim);
    assert_eq!(result.from.beliefs[0].claim.value, "New");
    assert!(result.from.truncated);
    assert!(result.to.truncated);
    assert!(!result.complete);
}

#[test]
fn dossier_and_comparison_reject_oversized_read_pages() {
    let mut db = database();
    let mut input = remember("a", "sam", "Acme");
    input.claim.as_mut().unwrap().value = "v".repeat(1_000_000);
    let claim_id = db.remember(input).unwrap().claim_id.unwrap();
    let dossier_error = db
        .evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id,
            limit: 10,
            enabled_features: Vec::new(),
        })
        .unwrap_err();
    assert!(matches!(dossier_error, Error::Invalid(_)));
    assert!(dossier_error.to_string().contains("read page limit"));
    let point = TemporalQuery {
        valid_at: 10,
        recorded_at: 10,
    };
    let comparison_error = db
        .temporal_compare(TemporalCompareInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            subject: "Sam".into(),
            predicate: "employer".into(),
            from: point.clone(),
            to: point,
            limit: 10,
            enabled_features: Vec::new(),
        })
        .unwrap_err();
    assert!(matches!(comparison_error, Error::Invalid(_)));
    assert!(comparison_error.to_string().contains("read page limit"));
}

#[test]
fn temporal_compare_skips_oversized_claims_beyond_the_display_limit() {
    let mut db = database();
    let mut older = remember("a", "sam", "Old");
    older.claim.as_mut().unwrap().value = "v".repeat(600_000);
    older.captured_at = 0;
    older.recorded_at = 10;
    older.claim.as_mut().unwrap().valid_from = 0;
    db.remember(older).unwrap();
    let mut newer = remember("a", "sam", "New");
    newer.captured_at = 0;
    newer.recorded_at = 20;
    newer.claim.as_mut().unwrap().valid_from = 0;
    let newer_id = db.remember(newer).unwrap().claim_id.unwrap();
    let point = TemporalQuery {
        valid_at: 30,
        recorded_at: 30,
    };
    let bounded = compare(&db, point.clone(), point.clone(), 1);
    assert_eq!(bounded.from.beliefs.len(), 1);
    assert_eq!(bounded.from.beliefs[0].claim.id, newer_id);
    assert!(bounded.from.truncated);
    let error = db
        .temporal_compare(TemporalCompareInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            subject: "Sam".into(),
            predicate: "employer".into(),
            from: point.clone(),
            to: point,
            limit: 10,
            enabled_features: Vec::new(),
        })
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)));
    assert!(error.to_string().contains("read page limit"));
}

#[test]
fn temporal_compare_diffs_use_full_sets_when_snapshot_is_truncated() {
    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let first_remembered = db.remember(first).unwrap();
    let first_claim = first_remembered.claim_id.unwrap();
    let mut second = remember("a", "sam", "Initech");
    second.captured_at = 0;
    second.recorded_at = 11;
    second.claim.as_mut().unwrap().valid_from = 0;
    let second_remembered = db.remember(second).unwrap();
    let second_claim = second_remembered.claim_id.unwrap();
    let corrected = db
        .correct(CorrectInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: first_claim.clone(),
            text: "Sam works at Beta".into(),
            value: "Beta".into(),
            valid_at: 15,
            recorded_at: 20,
        })
        .unwrap();

    let result = compare(
        &db,
        TemporalQuery {
            valid_at: 5,
            recorded_at: 12,
        },
        TemporalQuery {
            valid_at: 16,
            recorded_at: 25,
        },
        1,
    );
    assert_eq!(result.from.beliefs.len(), 1);
    assert_eq!(result.from.beliefs[0].claim.id, second_claim);
    assert_eq!(result.to.beliefs.len(), 1);
    assert_eq!(result.to.beliefs[0].claim.id, corrected.claim_id);
    assert!(result.from.truncated);
    assert!(result.to.truncated);
    assert!(!result.complete);
    assert_eq!(result.gained_claims, vec![corrected.claim_id.clone()]);
    assert_eq!(result.lost_claims, vec![first_claim]);
    assert!(!result.lost_claims.contains(&second_claim));
    assert_eq!(result.evidence_gained, vec![corrected.evidence_id]);
    assert_eq!(result.evidence_lost, vec![first_remembered.evidence_id]);
    assert!(
        !result
            .evidence_lost
            .contains(&second_remembered.evidence_id)
    );
}

#[test]
fn dossier_lists_all_competing_correction_rows() {
    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let old_claim_id = db.remember(first).unwrap().claim_id.unwrap();
    let first_correction = db
        .correct(CorrectInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: old_claim_id.clone(),
            text: "Sam works at Beta".into(),
            value: "Beta".into(),
            valid_at: 15,
            recorded_at: 20,
        })
        .unwrap();
    let mut competing = remember("a", "sam", "Gamma");
    competing.captured_at = 15;
    competing.recorded_at = 21;
    competing.claim.as_mut().unwrap().valid_from = 15;
    let competing = db.remember(competing).unwrap();
    let competing_claim_id = competing.claim_id.unwrap();
    db.connection
        .execute(
            "INSERT INTO corrections(tenant_id, person_id, superseded_claim_id, claim_id, source_id, evidence_id, valid_at, recorded_at) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "a",
                "sam",
                old_claim_id.0,
                competing_claim_id.0,
                competing.source_id.0,
                competing.evidence_id.0,
                15,
                21
            ],
        )
        .unwrap();

    let lineage = dossier(&db, &old_claim_id, 10);
    assert_eq!(lineage.superseded_by.len(), 2);
    assert!(lineage.superseded_by.contains(&first_correction.claim_id));
    assert!(lineage.superseded_by.contains(&competing_claim_id));
    assert!(lineage.replaces.is_empty());
    assert!(lineage.complete);
    assert!(lineage.gaps.is_empty());
    assert_eq!(
        dossier(&db, &first_correction.claim_id, 10).replaces,
        vec![old_claim_id.clone()]
    );
    assert_eq!(
        dossier(&db, &competing_claim_id, 10).replaces,
        vec![old_claim_id]
    );
}

#[test]
fn dossier_is_an_evidence_view_for_pending_and_archived_claims() {
    let mut db = database();
    let mut pending = remember("a", "sam", "Pending");
    let claim = pending.claim.as_mut().unwrap();
    claim.tier = MemoryTier::ShortTerm;
    claim.processing_state = MemoryProcessingState::Pending;
    let pending_claim_id = db.remember(pending).unwrap().claim_id.unwrap();
    let pending_dossier = dossier(&db, &pending_claim_id, 10);
    assert_eq!(pending_dossier.claim.tier, MemoryTier::ShortTerm);
    assert_eq!(
        pending_dossier.claim.processing_state,
        MemoryProcessingState::Pending
    );
    assert_eq!(pending_dossier.supports.len(), 1);
    assert!(matches!(
        db.get(GetInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            target: EmbeddingTarget::Claim(pending_claim_id),
        }),
        Err(Error::NotFound)
    ));

    let archived_claim_id = db
        .remember(remember("a", "sam", "Archived"))
        .unwrap()
        .claim_id
        .unwrap();
    db.archive(ArchiveInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        claim_id: archived_claim_id.clone(),
        recorded_at: 20,
    })
    .unwrap();
    let archived_dossier = dossier(&db, &archived_claim_id, 10);
    assert_eq!(archived_dossier.claim.tier, MemoryTier::Archive);
    assert_eq!(archived_dossier.supports.len(), 1);
    assert!(matches!(
        db.get(GetInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            target: EmbeddingTarget::Claim(archived_claim_id),
        }),
        Err(Error::NotFound)
    ));
}

#[test]
fn dossier_reports_deleted_support_with_remaining_live_support() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let live_support = db
        .remember(remember_raw("a", "sam", "Second supporting note"))
        .unwrap();
    link(
        &mut db,
        &claim_id,
        &live_support.evidence_id,
        EvidenceRelation::Supports,
        5_000,
    );
    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: remembered.source_id,
        deleted_at: 11,
    })
    .unwrap();
    let result = dossier(&db, &claim_id, 10);
    assert_eq!(result.claim.status, ClaimStatus::Accepted);
    assert_eq!(result.supports.len(), 1);
    assert_eq!(result.supports[0].evidence_id, live_support.evidence_id);
    assert!(!result.complete);
    assert_eq!(result.gaps.len(), 1);
    assert!(result.gaps[0].contains("1 linked evidence record(s) are unavailable"));
}

#[test]
fn temporal_compare_handles_half_open_time_boundaries() {
    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let old_claim_id = db.remember(first).unwrap().claim_id.unwrap();
    let corrected = db
        .correct(CorrectInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id: old_claim_id,
            text: "Sam works at Beta".into(),
            value: "Beta".into(),
            valid_at: 15,
            recorded_at: 20,
        })
        .unwrap();

    let start = TemporalQuery {
        valid_at: 0,
        recorded_at: 10,
    };
    let inclusive = compare(&db, start.clone(), start, 10);
    assert_eq!(inclusive.from.beliefs.len(), 1);
    assert_eq!(inclusive.from.beliefs[0].claim.value, "Acme");
    assert_eq!(inclusive.from.beliefs[0].support_evidence_ids.len(), 1);

    let at_valid_end = TemporalQuery {
        valid_at: 15,
        recorded_at: 19,
    };
    let valid_end = compare(&db, at_valid_end.clone(), at_valid_end, 10);
    assert!(valid_end.from.beliefs.is_empty());

    let at_recorded_end = TemporalQuery {
        valid_at: 14,
        recorded_at: 20,
    };
    let recorded_end = compare(&db, at_recorded_end.clone(), at_recorded_end, 10);
    assert!(recorded_end.from.beliefs.is_empty());

    let at_new_start = TemporalQuery {
        valid_at: 15,
        recorded_at: 20,
    };
    let new_start = compare(&db, at_new_start.clone(), at_new_start, 10);
    assert_eq!(new_start.from.beliefs.len(), 1);
    assert_eq!(new_start.from.beliefs[0].claim.id, corrected.claim_id);
    assert_eq!(new_start.from.beliefs[0].support_evidence_ids.len(), 1);
}

#[test]
fn reads_do_not_write_claims_commits_or_exposure_statistics() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let _ = dossier(&db, &claim_id, 10);
    let point = TemporalQuery {
        valid_at: 10,
        recorded_at: 10,
    };
    let _ = compare(&db, point.clone(), point, 10);
    let exposures: u64 = db
        .connection
        .query_row("SELECT COUNT(*) FROM retrieval_stats", [], |row| row.get(0))
        .unwrap();
    assert_eq!(exposures, 0);
    let commits: u64 = db
        .connection
        .query_row("SELECT COUNT(*) FROM memory_commits", [], |row| row.get(0))
        .unwrap();
    assert_eq!(commits, 1);
    let (status, value): (String, String) = db
        .connection
        .query_row(
            "SELECT status, value FROM claims WHERE id = ?1",
            [&claim_id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "accepted");
    assert_eq!(value, "Acme");
}

#[test]
fn temporal_compare_reports_deleted_data_limitation_and_no_match_gap() {
    let mut db = database();
    let empty_point = TemporalQuery {
        valid_at: 10,
        recorded_at: 10,
    };
    let no_match = compare(&db, empty_point.clone(), empty_point.clone(), 10);
    assert!(no_match.from.beliefs.is_empty());
    assert!(no_match.to.beliefs.is_empty());
    assert_eq!(no_match.gaps, vec!["no matching claims at either point"]);
    assert!(!no_match.complete);
    assert_eq!(no_match.limitations.len(), 2);
    assert!(no_match.limitations[1].contains("deleted evidence"));

    let mut base = remember("a", "sam", "Acme");
    base.captured_at = 0;
    base.recorded_at = 10;
    base.claim.as_mut().unwrap().valid_from = 0;
    let remembered = db.remember(base).unwrap();
    let _ = remembered.claim_id.unwrap();
    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: remembered.source_id,
        deleted_at: 11,
    })
    .unwrap();
    let deleted = compare(
        &db,
        TemporalQuery {
            valid_at: 10,
            recorded_at: 10,
        },
        TemporalQuery {
            valid_at: 10,
            recorded_at: 12,
        },
        10,
    );
    assert!(deleted.from.beliefs.is_empty());
    assert!(deleted.to.beliefs.is_empty());
    assert!(deleted.lost_claims.is_empty());
    assert!(deleted.evidence_lost.is_empty());
    assert!(
        deleted
            .gaps
            .contains(&"no matching claims at either point".to_owned())
    );
    assert!(deleted.limitations[1].contains("deleted evidence"));

    let mut survivor_db = database();
    let mut base = remember("a", "sam", "Acme");
    base.captured_at = 0;
    base.recorded_at = 10;
    base.claim.as_mut().unwrap().valid_from = 0;
    let remembered = survivor_db.remember(base).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let extra = survivor_db
        .remember(remember_raw("a", "sam", "Second support"))
        .unwrap();
    link(
        &mut survivor_db,
        &claim_id,
        &extra.evidence_id,
        EvidenceRelation::Supports,
        5_000,
    );
    survivor_db
        .delete_source(DeleteInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            source_id: remembered.source_id,
            deleted_at: 11,
        })
        .unwrap();
    let survivor = compare(
        &survivor_db,
        TemporalQuery {
            valid_at: 10,
            recorded_at: 10,
        },
        TemporalQuery {
            valid_at: 10,
            recorded_at: 12,
        },
        10,
    );
    assert_eq!(survivor.from.beliefs.len(), 1);
    assert_eq!(survivor.to.beliefs.len(), 1);
    assert_eq!(
        survivor.to.beliefs[0].support_evidence_ids,
        vec![extra.evidence_id]
    );
    assert!(survivor.evidence_lost.is_empty());
    assert!(survivor.complete);
    assert!(survivor.limitations[1].contains("deleted evidence"));
}

#[test]
fn dossier_gated_deleted_links_need_the_enabled_feature_for_a_gap() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    let mut contradiction = remember_raw("a", "sam", "Secret contradiction");
    contradiction.feature_flag = Some("personality".into());
    let flagged = db.remember(contradiction).unwrap();
    link(
        &mut db,
        &claim_id,
        &flagged.evidence_id,
        EvidenceRelation::Contradicts,
        5_000,
    );
    db.delete_source(DeleteInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        source_id: flagged.source_id,
        deleted_at: 11,
    })
    .unwrap();
    let hidden = dossier(&db, &claim_id, 10);
    assert!(hidden.contradictions.is_empty());
    assert!(hidden.complete);
    assert!(hidden.gaps.is_empty());
    let visible = db
        .evidence_dossier(EvidenceDossierInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            claim_id,
            limit: 10,
            enabled_features: vec!["personality".into()],
        })
        .unwrap();
    assert!(visible.contradictions.is_empty());
    assert!(!visible.complete);
    assert_eq!(visible.gaps.len(), 1);
    assert!(visible.gaps[0].contains("1 linked evidence record(s) are unavailable"));
}

#[test]
fn dossier_clamps_limit_to_one_hundred() {
    let mut db = database();
    let remembered = db.remember(remember("a", "sam", "Acme")).unwrap();
    let claim_id = remembered.claim_id.unwrap();
    for index in 0..100 {
        let extra = db
            .remember(remember_raw("a", "sam", &format!("Support note {index}")))
            .unwrap();
        link(
            &mut db,
            &claim_id,
            &extra.evidence_id,
            EvidenceRelation::Supports,
            5_000,
        );
    }
    let result = dossier(&db, &claim_id, 1_000);
    assert_eq!(result.supports.len(), 100);
    assert!(!result.complete);
    assert_eq!(result.gaps.len(), 1);
    assert_eq!(result.gaps[0], "supporting evidence truncated at limit 100");
}

#[test]
fn dossier_is_an_evidence_view_for_blocked_claims() {
    let mut db = database();
    let mut blocked = remember("a", "sam", "Blocked");
    let claim = blocked.claim.as_mut().unwrap();
    claim.tier = MemoryTier::ShortTerm;
    claim.processing_state = MemoryProcessingState::Blocked;
    let claim_id = db.remember(blocked).unwrap().claim_id.unwrap();
    let result = dossier(&db, &claim_id, 10);
    assert_eq!(
        result.claim.processing_state,
        MemoryProcessingState::Blocked
    );
    assert_eq!(result.supports.len(), 1);
    assert!(matches!(
        db.get(GetInput {
            tenant_id: TenantId("a".into()),
            person_id: PersonId("sam".into()),
            target: EmbeddingTarget::Claim(claim_id),
        }),
        Err(Error::NotFound)
    ));
}

#[test]
fn temporal_compare_snapshot_matches_historical_search_visibility() {
    use std::collections::BTreeSet;

    let mut db = database();
    let mut first = remember("a", "sam", "Acme");
    first.captured_at = 0;
    first.recorded_at = 10;
    first.claim.as_mut().unwrap().valid_from = 0;
    let first_claim = db.remember(first).unwrap().claim_id.unwrap();
    let mut second = remember("a", "sam", "Initech");
    second.captured_at = 0;
    second.recorded_at = 11;
    second.claim.as_mut().unwrap().valid_from = 0;
    db.remember(second).unwrap();
    db.correct(CorrectInput {
        tenant_id: TenantId("a".into()),
        person_id: PersonId("sam".into()),
        claim_id: first_claim,
        text: "Sam works at Beta".into(),
        value: "Beta".into(),
        valid_at: 15,
        recorded_at: 20,
    })
    .unwrap();
    let mut flagged = remember("a", "sam", "Alpha");
    flagged.captured_at = 0;
    flagged.recorded_at = 12;
    flagged.feature_flag = Some("personality".into());
    flagged.claim.as_mut().unwrap().valid_from = 0;
    db.remember(flagged).unwrap();
    let mut pending = remember("a", "sam", "Pending");
    pending.captured_at = 0;
    pending.recorded_at = 13;
    pending.claim.as_mut().unwrap().valid_from = 0;
    pending.claim.as_mut().unwrap().tier = MemoryTier::ShortTerm;
    pending.claim.as_mut().unwrap().processing_state = MemoryProcessingState::Pending;
    db.remember(pending).unwrap();

    for features in [Vec::<String>::new(), vec!["personality".to_owned()]] {
        for (valid_at, recorded_at) in [(0, 9), (5, 12), (16, 25), (30, 30)] {
            let point = TemporalQuery {
                valid_at,
                recorded_at,
            };
            let search = db
                .search(SearchInput {
                    tenant_id: TenantId("a".into()),
                    person_id: PersonId("sam".into()),
                    query: "Sam employer".into(),
                    limit: 100,
                    query_embedding: None,
                    as_of: Some(point.clone()),
                    enabled_features: features.clone(),
                })
                .unwrap();
            let search_claims = search
                .items
                .iter()
                .filter_map(|item| match &item.memory {
                    MemoryRef::Claim(id) => Some(id.clone()),
                    _ => None,
                })
                .collect::<BTreeSet<_>>();
            let comparison = db
                .temporal_compare(TemporalCompareInput {
                    tenant_id: TenantId("a".into()),
                    person_id: PersonId("sam".into()),
                    subject: "Sam".into(),
                    predicate: "employer".into(),
                    from: point.clone(),
                    to: point,
                    limit: 100,
                    enabled_features: features.clone(),
                })
                .unwrap();
            let snapshot_claims = comparison
                .from
                .beliefs
                .iter()
                .map(|belief| belief.claim.id.clone())
                .collect::<BTreeSet<_>>();
            assert_eq!(search_claims, snapshot_claims);
        }
    }
}
