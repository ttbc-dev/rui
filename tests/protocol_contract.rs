use rui::protocol::*;
use serde_json::{Value, json};

fn request() -> ExportRequest {
    ExportRequest {
        protocol_version: ProtocolVersion::V1,
        after: None,
        cursor: None,
        limit: 100,
    }
}

fn page() -> ExportPage {
    ExportPage {
        protocol_version: ProtocolVersion::V1,
        installation_id: "inst-1".into(),
        store_epoch: "epoch-1".into(),
        snapshot_id: "snap-1".into(),
        snapshot_seq: 10,
        retained_from_seq: 1,
        after_seq: None,
        entities: vec![],
        links: vec![],
        artifacts: vec![],
        gaps: vec![],
        next_cursor: None,
        checkpoint: Some("ckpt-1".into()),
    }
}

fn work_body(source_id: &str, revision: &str, revision_seq: u64) -> RecordBody {
    RecordBody {
        record_kind: RecordKind::Entity,
        source_id: source_id.into(),
        revision: revision.into(),
        revision_seq,
        work_id: source_id.into(),
        assertion: Assertion::Observed,
        source_refs: vec![],
        data: RecordData::Entity {
            entity: EntityPayload::Work {
                work_id: source_id.into(),
                version: 1,
                intent: None,
                requirements: vec![],
                constraints: vec![],
                dispatch_source: None,
            },
        },
    }
}

fn wrap(body: &RecordBody, change_seq: u64) -> Record {
    let body_json = serde_json::to_string(body).unwrap();
    Record {
        source_id: body.source_id.clone(),
        revision: body.revision.clone(),
        revision_seq: body.revision_seq,
        change_seq,
        body_sha256: sha256(body_json.as_bytes()),
        body_json,
    }
}

fn descriptor() -> ArtifactDescriptor {
    ArtifactDescriptor {
        artifact_id: "art-1".into(),
        identity: ArtifactIdentity {
            installation_id: "inst-1".into(),
            store_epoch: "epoch-1".into(),
            source_id: "obs-1".into(),
            revision: "rev-1".into(),
            revision_seq: 1,
        },
        sha256: sha256(b"payload"),
        byte_length: 7,
        media_type: "application/json".into(),
        availability: Availability::Available,
    }
}

fn export_envelope(result: Value) -> Value {
    json!({
        "schema_version": "1",
        "status": "accepted",
        "command": {"id": null, "kind": "evidence_export", "actor": "rui", "idempotency_key": null},
        "work_id": null,
        "execution_id": null,
        "result": result,
        "reason": null,
        "evidence_refs": [],
        "sources": [],
        "as_of": 10
    })
}

#[test]
fn valid_final_page_validates() {
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    assert_eq!(validate_page(&request(), &p), Ok(()));
    let raw = serde_json::to_vec(&p).unwrap();
    assert_eq!(decode_page(&raw).unwrap(), p);
}

#[test]
fn decode_page_rejects_unknown_protocol_version() {
    let mut v = serde_json::to_value(page()).unwrap();
    v["protocol_version"] = json!("rui-evidence/2");
    let raw = serde_json::to_vec(&v).unwrap();
    assert_eq!(decode_page(&raw), Err(ValidationError::UnsupportedProtocol));
}

#[test]
fn decode_page_rejects_malformed_json() {
    assert_eq!(decode_page(b"{"), Err(ValidationError::InvalidJson));
    assert_eq!(
        decode_page(b"{\"protocol_version\":\"rui-evidence/1\"}"),
        Err(ValidationError::InvalidJson)
    );
}

#[test]
fn decode_page_rejects_oversized_raw_page() {
    let raw = vec![b' '; MAX_PAGE_BYTES + 1];
    assert_eq!(decode_page(&raw), Err(ValidationError::PageSize));
}

#[test]
fn request_rejects_after_and_cursor_together() {
    let mut r = request();
    r.after = Some("ckpt".into());
    r.cursor = Some("cur".into());
    assert_eq!(validate_request(&r), Err(ValidationError::InvalidRequest));
}

#[test]
fn request_rejects_zero_and_oversized_limit() {
    let mut r = request();
    r.limit = 0;
    assert_eq!(validate_request(&r), Err(ValidationError::InvalidRequest));
    r.limit = 501;
    assert_eq!(validate_request(&r), Err(ValidationError::InvalidRequest));
}

#[test]
fn page_rejects_both_pagination_tokens() {
    let mut p = page();
    p.next_cursor = Some("cur".into());
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::PageTokens)
    );
}

#[test]
fn page_rejects_neither_pagination_token() {
    let mut p = page();
    p.checkpoint = None;
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::PageTokens)
    );
}

#[test]
fn continuing_page_requires_records() {
    let mut p = page();
    p.checkpoint = None;
    p.next_cursor = Some("cur".into());
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::PageTokens)
    );
}

#[test]
fn record_rejects_wrapper_body_identity_mismatch() {
    let mut r = wrap(&work_body("work-1", "rev-1", 1), 5);
    r.source_id = "other".into();
    let mut p = page();
    p.entities.push(r);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::BodyIdentity)
    );
}

#[test]
fn record_rejects_body_digest_mismatch() {
    let mut r = wrap(&work_body("work-1", "rev-1", 1), 5);
    r.body_sha256 = sha256(b"different");
    let mut p = page();
    p.entities.push(r.clone());
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::BodyDigest)
    );
    r.body_sha256 = "not-hex".into();
    p.entities[0] = r;
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::BodyDigest)
    );
}

#[test]
fn record_rejects_kind_mismatch_with_page_array() {
    let r = wrap(&work_body("work-1", "rev-1", 1), 5);
    let mut p = page();
    p.links.push(r);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::RecordKindMismatch)
    );
}

#[test]
fn page_rejects_out_of_order_records() {
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-2", 2), 7));
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::Ordering)
    );
}

#[test]
fn record_rejects_change_seq_above_watermark() {
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 11));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::Watermark)
    );
}

#[test]
fn delta_page_requires_matching_request() {
    let mut p = page();
    p.after_seq = Some(3);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::InvalidRequest)
    );
    let mut r = request();
    r.after = Some("ckpt".into());
    p.after_seq = None;
    assert_eq!(validate_page(&r, &p), Err(ValidationError::InvalidRequest));
}

#[test]
fn artifact_descriptor_absent_valid_and_invalid() {
    assert_eq!(validate_page(&request(), &page()), Ok(()));

    let mut p = page();
    p.artifacts.push(descriptor());
    assert_eq!(validate_page(&request(), &p), Ok(()));

    let mut bad = descriptor();
    bad.artifact_id = " ".into();
    p.artifacts[0] = bad;
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );

    let mut bad = descriptor();
    bad.sha256 = "zz".repeat(32);
    p.artifacts[0] = bad;
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );
}

#[test]
fn artifact_descriptor_rejects_oversized_available() {
    let mut p = page();
    let mut a = descriptor();
    a.byte_length = MAX_ARTIFACT_BYTES as u64 + 1;
    p.artifacts.push(a);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactTooLarge)
    );
}

#[test]
fn artifact_descriptor_rejects_foreign_identity() {
    let mut p = page();
    let mut a = descriptor();
    a.identity.installation_id = "other-inst".into();
    p.artifacts.push(a);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );
}

#[test]
fn gap_history_scope_must_match_retention_boundary() {
    let mut p = page();
    p.retained_from_seq = 4;
    p.gaps.push(Gap {
        code: GapCode::RetentionExpired,
        scope: GapScope::History { before_seq: 4 },
        evidence_class: EvidenceClass::History,
        reason: "purged".into(),
    });
    assert_eq!(validate_page(&request(), &p), Ok(()));

    p.gaps[0].scope = GapScope::History { before_seq: 3 };
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn body_parses_each_operation_variant() {
    let work = work_body("work-1", "rev-1", 1);
    assert_eq!(
        parse_record(&wrap(&work, 1), RecordKind::Entity).unwrap(),
        work
    );

    let link = RecordBody {
        record_kind: RecordKind::Link,
        source_id: "link-1".into(),
        revision: "rev-1".into(),
        revision_seq: 1,
        work_id: "work-1".into(),
        assertion: Assertion::SourceClaim,
        source_refs: vec![SourceRef {
            artifact_id: "art-1".into(),
            sha256: "a".repeat(64),
            locator: Locator::ByteRange { start: 0, end: 4 },
        }],
        data: RecordData::Link {
            relation: Relation::WorkHasExecution,
            from: RevisionRef {
                source_id: "work-1".into(),
                revision: "rev-1".into(),
            },
            to: RevisionRef {
                source_id: "exec-1".into(),
                revision: "rev-1".into(),
            },
        },
    };
    assert_eq!(
        parse_record(&wrap(&link, 2), RecordKind::Link).unwrap(),
        link
    );

    for data in [
        RecordData::EntityTombstone {
            entity_type: EntityType::FindingOccurrence,
            reason: "retracted".into(),
        },
        RecordData::LinkTombstone {
            relation: Relation::RepairAddressesFinding,
            from: RevisionRef {
                source_id: "repair-1".into(),
                revision: "rev-1".into(),
            },
            to: RevisionRef {
                source_id: "finding-1".into(),
                revision: "rev-1".into(),
            },
            reason: "retracted".into(),
        },
    ] {
        let kind = match data {
            RecordData::EntityTombstone { .. } => RecordKind::Entity,
            _ => RecordKind::Link,
        };
        let body = RecordBody {
            record_kind: kind,
            source_id: "src-1".into(),
            revision: "rev-2".into(),
            revision_seq: 2,
            work_id: "work-1".into(),
            assertion: Assertion::Observed,
            source_refs: vec![SourceRef {
                artifact_id: "art-1".into(),
                sha256: "a".repeat(64),
                locator: Locator::JsonPointer {
                    pointer: "/x".into(),
                },
            }],
            data,
        };
        assert_eq!(parse_record(&wrap(&body, 3), kind).unwrap(), body);
    }
}

#[test]
fn tombstone_and_link_bodies_require_source_evidence() {
    let body = RecordBody {
        record_kind: RecordKind::Link,
        source_id: "link-1".into(),
        revision: "rev-1".into(),
        revision_seq: 1,
        work_id: "work-1".into(),
        assertion: Assertion::Observed,
        source_refs: vec![],
        data: RecordData::Link {
            relation: Relation::ExecutionHasOutcome,
            from: RevisionRef {
                source_id: "exec-1".into(),
                revision: "rev-1".into(),
            },
            to: RevisionRef {
                source_id: "out-1".into(),
                revision: "rev-1".into(),
            },
        },
    };
    assert_eq!(
        parse_record(&wrap(&body, 1), RecordKind::Link),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn inference_assertions_require_attribution_fields() {
    let mut body = work_body("work-1", "rev-1", 1);
    body.assertion = Assertion::ModelInterpretation {
        author: " ".into(),
        tool: "t".into(),
        version: "v".into(),
        rationale: "r".into(),
    };
    assert_eq!(
        parse_record(&wrap(&body, 1), RecordKind::Entity),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn accepted_export_envelope_decodes_and_validates() {
    let p = page();
    let env = export_envelope(serde_json::to_value(&p).unwrap());
    let decoded = decode_export_envelope(&serde_json::to_vec(&env).unwrap()).unwrap();
    assert_eq!(decoded.result.unwrap(), p);
    assert_eq!(decoded.as_of, Some(10));
}

#[test]
fn error_envelope_decodes_typed_reason_code() {
    let env = json!({
        "schema_version": "1",
        "status": "error",
        "command": null,
        "work_id": null,
        "execution_id": null,
        "result": null,
        "reason": {"code": "snapshot_expired", "message": "snapshot gone"},
        "evidence_refs": []
    });
    let decoded = decode_export_envelope(&serde_json::to_vec(&env).unwrap()).unwrap();
    assert_eq!(decoded.reason.unwrap().code, ErrorCode::SnapshotExpired);
}

#[test]
fn accepted_envelope_rejects_missing_result_or_stale_as_of() {
    let mut env = export_envelope(Value::Null);
    assert_eq!(
        decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
    env = export_envelope(serde_json::to_value(page()).unwrap());
    env["as_of"] = json!(9);
    assert_eq!(
        decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
    env["as_of"] = json!(10);
    env["sources"] = Value::Null;
    assert_eq!(
        decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn error_envelope_rejects_missing_reason() {
    let env = json!({
        "schema_version": "1",
        "status": "error",
        "command": null,
        "work_id": null,
        "execution_id": null,
        "result": null,
        "reason": null,
        "evidence_refs": []
    });
    assert_eq!(
        decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn artifact_result_verifies_binding_digest_and_length() {
    let request = ArtifactRequest {
        protocol_version: ProtocolVersion::V1,
        artifact_id: "art-1".into(),
        sha256: sha256(b"payload"),
    };
    let expected = descriptor();
    let result = ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: expected.clone(),
        bytes_written: 7,
    };
    assert_eq!(
        validate_artifact_result(&request, &expected, &result, b"payload"),
        Ok(())
    );

    let mut bad_bytes = result.clone();
    assert_eq!(
        validate_artifact_result(&request, &expected, &bad_bytes, b"payload!"),
        Err(ValidationError::ArtifactLength)
    );
    bad_bytes.bytes_written = 8;
    bad_bytes.descriptor.byte_length = 8;
    assert_eq!(
        validate_artifact_result(&request, &expected, &bad_bytes, b"payload!"),
        Err(ValidationError::ArtifactIdentityMismatch)
    );
}

fn artifact_envelope(result: Value) -> Value {
    json!({
        "schema_version": "1",
        "status": "accepted",
        "command": {"id": null, "kind": "evidence_artifact", "actor": "rui", "idempotency_key": null},
        "work_id": null,
        "execution_id": null,
        "result": result,
        "reason": null,
        "evidence_refs": []
    })
}

#[test]
fn combined_decode_validates_page_against_request() {
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    let env = export_envelope(serde_json::to_value(&p).unwrap());
    let raw = serde_json::to_vec(&env).unwrap();
    assert!(decode_and_validate_export(&raw, &request()).is_ok());

    p.next_cursor = Some("cur".into());
    let env = export_envelope(serde_json::to_value(&p).unwrap());
    let raw = serde_json::to_vec(&env).unwrap();
    assert!(decode_export_envelope(&raw).is_ok());
    assert_eq!(
        decode_and_validate_export(&raw, &request()),
        Err(ValidationError::PageTokens)
    );
}

#[test]
fn artifact_envelope_decodes_and_validates_receipt() {
    let result = ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: descriptor(),
        bytes_written: 7,
    };
    let env = artifact_envelope(serde_json::to_value(&result).unwrap());
    let decoded = decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()).unwrap();
    assert_eq!(decoded.result.unwrap(), result);
}

#[test]
fn artifact_envelope_rejects_unavailable_result() {
    let mut result = ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: descriptor(),
        bytes_written: 7,
    };
    result.descriptor.availability = Availability::Unavailable;
    let env = artifact_envelope(serde_json::to_value(&result).unwrap());
    assert_eq!(
        decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::ArtifactUnavailable)
    );
}

#[test]
fn artifact_result_rejects_request_digest_mismatch() {
    let mut request = ArtifactRequest {
        protocol_version: ProtocolVersion::V1,
        artifact_id: "art-1".into(),
        sha256: sha256(b"other-bytes"),
    };
    let expected = descriptor();
    let result = ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: expected.clone(),
        bytes_written: 7,
    };
    assert_eq!(
        validate_artifact_result(&request, &expected, &result, b"payload"),
        Err(ValidationError::ArtifactDigest)
    );
    request.sha256 = expected.sha256.clone();
    let mut unavailable = expected.clone();
    unavailable.availability = Availability::Unavailable;
    assert_eq!(
        validate_artifact_result(&request, &unavailable, &result, b"payload"),
        Err(ValidationError::ArtifactUnavailable)
    );
}

#[test]
fn artifact_envelope_rejects_unknown_inner_version() {
    let mut result = serde_json::to_value(ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: descriptor(),
        bytes_written: 7,
    })
    .unwrap();
    result["protocol_version"] = json!("rui-evidence/9");
    let env = artifact_envelope(result);
    assert_eq!(
        decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::UnsupportedProtocol)
    );
}

#[test]
fn envelope_rejects_unknown_outer_schema_version() {
    let mut env = export_envelope(serde_json::to_value(page()).unwrap());
    env["schema_version"] = json!("2");
    assert_eq!(
        decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidJson)
    );
}

#[test]
fn export_envelope_rejects_unknown_inner_protocol_version() {
    let mut result = serde_json::to_value(page()).unwrap();
    result["protocol_version"] = json!("rui-evidence/9");
    let env = export_envelope(result);
    assert_eq!(
        decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::UnsupportedProtocol)
    );
}

#[test]
fn body_rejects_excess_intrinsic_references() {
    fn requirements_mut(body: &mut RecordBody) -> &mut Vec<RevisionRef> {
        let RecordData::Entity {
            entity: EntityPayload::Work { requirements, .. },
        } = &mut body.data
        else {
            unreachable!()
        };
        requirements
    }
    let mut body = work_body("work-1", "rev-1", 1);
    *requirements_mut(&mut body) = (0..500)
        .map(|i| RevisionRef {
            source_id: format!("req-{i}"),
            revision: "r1".into(),
        })
        .collect();
    assert!(parse_record(&wrap(&body, 1), RecordKind::Entity).is_ok());
    requirements_mut(&mut body).push(RevisionRef {
        source_id: "req-500".into(),
        revision: "r1".into(),
    });
    assert_eq!(
        parse_record(&wrap(&body, 1), RecordKind::Entity),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn body_rejects_blank_revision_references() {
    let mut link = RecordBody {
        record_kind: RecordKind::Link,
        source_id: "link-1".into(),
        revision: "rev-1".into(),
        revision_seq: 1,
        work_id: "work-1".into(),
        assertion: Assertion::Observed,
        source_refs: vec![SourceRef {
            artifact_id: "art-1".into(),
            sha256: "a".repeat(64),
            locator: Locator::ByteRange { start: 0, end: 4 },
        }],
        data: RecordData::Link {
            relation: Relation::WorkHasExecution,
            from: RevisionRef {
                source_id: " ".into(),
                revision: "rev-1".into(),
            },
            to: RevisionRef {
                source_id: "exec-1".into(),
                revision: "rev-1".into(),
            },
        },
    };
    assert_eq!(
        parse_record(&wrap(&link, 1), RecordKind::Link),
        Err(ValidationError::InvalidField)
    );

    link.record_kind = RecordKind::Entity;
    link.source_id = "work-1".into();
    link.data = RecordData::Entity {
        entity: EntityPayload::Work {
            work_id: "work-1".into(),
            version: 1,
            intent: None,
            requirements: vec![RevisionRef {
                source_id: String::new(),
                revision: "r1".into(),
            }],
            constraints: vec![],
            dispatch_source: None,
        },
    };
    link.source_refs.clear();
    assert_eq!(
        parse_record(&wrap(&link, 2), RecordKind::Entity),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn page_rejects_conflicting_repeated_descriptors() {
    let mut p = page();
    p.artifacts.push(descriptor());
    p.artifacts.push(descriptor());
    assert_eq!(validate_page(&request(), &p), Ok(()));
    p.artifacts[1].sha256 = sha256(b"other");
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );
}

#[test]
fn page_rejects_duplicate_revision_in_one_page() {
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 6));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::DuplicateRevision)
    );
}

#[test]
fn page_rejects_revision_seq_rebinding() {
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    // Same source_id and revision_seq, different revision -> binding conflict.
    p.entities.push(wrap(&work_body("work-1", "rev-2", 1), 6));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );

    // Same source_id and revision identity again (even with a different
    // revision_seq) is a duplicate identity, not a binding conflict.
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    p.entities.push(wrap(&work_body("work-1", "rev-1", 2), 6));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::DuplicateRevision)
    );

    // An artifact identity that conflicts with a record's binding is rejected.
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    let mut a = descriptor();
    a.identity.source_id = "work-1".into();
    a.identity.revision = "rev-1".into();
    a.identity.revision_seq = 2;
    p.artifacts.push(a);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );
}
