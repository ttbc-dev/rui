use rui::protocol::*;
use rui::source::SourceError;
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
        Err(ValidationError::InvalidField)
    );

    let mut bad = descriptor();
    bad.sha256 = "zz".repeat(32);
    p.artifacts[0] = bad;
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::InvalidField)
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
        Err(ValidationError::InvalidField)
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
fn accepted_export_requires_snapshot_fields() {
    let p = page();
    let env = export_envelope(serde_json::to_value(&p).unwrap());
    let decoded = decode_export_envelope(&serde_json::to_vec(&env).unwrap()).unwrap();
    assert_eq!(decoded.result.unwrap(), p);
    assert_eq!(decoded.as_of, Some(10));

    for key in ["sources", "as_of"] {
        let mut env = export_envelope(serde_json::to_value(&p).unwrap());
        env.as_object_mut().unwrap().remove(key);
        assert_eq!(
            decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
            Err(ValidationError::InvalidField),
            "missing {key}"
        );
        let mut env = export_envelope(serde_json::to_value(&p).unwrap());
        env[key] = Value::Null;
        assert_eq!(
            decode_export_envelope(&serde_json::to_vec(&env).unwrap()),
            Err(ValidationError::InvalidField),
            "null {key}"
        );
    }
    let mut env = export_envelope(serde_json::to_value(&p).unwrap());
    env.as_object_mut().unwrap().remove("sources");
    env.as_object_mut().unwrap().remove("as_of");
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
        Err(ValidationError::ArtifactDigest)
    );
}

#[test]
fn page_rejects_non_digest_repeated_descriptor_divergence_as_schema() {
    let mut p = page();
    p.artifacts.push(descriptor());
    let mut changed = descriptor();
    changed.media_type = "text/plain".into();
    p.artifacts.push(changed);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn page_rejects_repeated_descriptor_with_differing_identity_as_schema() {
    let mut p = page();
    p.artifacts.push(descriptor());
    let mut changed = descriptor();
    changed.identity.revision = "rev-2".into();
    changed.identity.revision_seq = 2;
    changed.sha256 = sha256(b"other");
    p.artifacts.push(changed);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::InvalidField)
    );
    assert_eq!(
        SourceError::Invalid(ValidationError::InvalidField)
            .to_rui_error()
            .exit_code(),
        2
    );
}

#[test]
fn page_rejects_repeated_descriptor_with_malformed_digest_as_schema() {
    let mut p = page();
    p.artifacts.push(descriptor());
    let mut changed = descriptor();
    changed.sha256 = "zz".repeat(32);
    p.artifacts.push(changed);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::InvalidField)
    );
    assert_eq!(
        SourceError::Invalid(ValidationError::InvalidField)
            .to_rui_error()
            .exit_code(),
        2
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
fn page_splits_duplicate_identity_by_digest() {
    // RM-7: the same (source_id, revision) twice is a schema duplicate
    // only when the declared digests match; two digests is the
    // identity conflict (exit 5), checked before bodies are parsed.
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 6));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::DuplicateRevision)
    );

    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    let mut other = wrap(&work_body("work-1", "rev-1", 2), 6);
    other.body_sha256 = "f".repeat(64);
    p.entities.push(other);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ConflictingRevision)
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
    // revision_seq) carries a different body digest — RM-7's identity
    // conflict, not a schema duplicate.
    let mut p = page();
    p.entities.push(wrap(&work_body("work-1", "rev-1", 1), 5));
    p.entities.push(wrap(&work_body("work-1", "rev-1", 2), 6));
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ConflictingRevision)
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

#[test]
fn page_accepts_documented_shape_without_retention_boundary() {
    let mut v = serde_json::to_value(page()).unwrap();
    v.as_object_mut().unwrap().remove("retained_from_seq");
    let decoded = decode_page(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(decoded.retained_from_seq, 0);
    assert_eq!(validate_page(&request(), &decoded), Ok(()));
}

#[test]
fn page_binds_source_ref_digest_to_descriptor() {
    let mut link = RecordBody {
        record_kind: RecordKind::Link,
        source_id: "link-1".into(),
        revision: "rev-1".into(),
        revision_seq: 1,
        work_id: "work-1".into(),
        assertion: Assertion::SourceClaim,
        source_refs: vec![SourceRef {
            artifact_id: "art-1".into(),
            sha256: sha256(b"payload"),
            locator: Locator::ByteRange { start: 0, end: 7 },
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
    let mut p = page();
    p.artifacts.push(descriptor());
    p.links.push(wrap(&link, 5));
    assert_eq!(validate_page(&request(), &p), Ok(()));

    // A citation of art-1 carrying a different digest than the descriptor
    // is a provenance binding conflict, not a fetch-time detail.
    link.source_refs[0].sha256 = sha256(b"other");
    p.links[0] = wrap(&link, 5);
    assert_eq!(
        validate_page(&request(), &p),
        Err(ValidationError::ArtifactIdentityMismatch)
    );

    // An artifact with no descriptor on the page stays fetch-only.
    link.source_refs[0].artifact_id = "art-9".into();
    p.links[0] = wrap(&link, 5);
    assert_eq!(validate_page(&request(), &p), Ok(()));
}

#[test]
fn artifact_envelope_omits_snapshot_fields() {
    let result = serde_json::to_value(ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: descriptor(),
        bytes_written: 7,
    })
    .unwrap();
    let env = artifact_envelope(result.clone());
    assert!(decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()).is_ok());

    // The frozen protocol: artifact receipts omit `sources`/`as_of`;
    // a receipt carrying either is malformed.
    let mut env = artifact_envelope(result.clone());
    env["sources"] =
        json!([{"source": "taisan-local", "availability": "known", "observed_unix_seconds": null}]);
    assert_eq!(
        decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
    let mut env = artifact_envelope(result);
    env["as_of"] = json!(10);
    assert_eq!(
        decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
}

fn revision_ref(source_id: &str, revision: &str) -> RevisionRef {
    RevisionRef {
        source_id: source_id.into(),
        revision: revision.into(),
    }
}

fn entity_record(
    source_id: &str,
    revision: &str,
    revision_seq: u64,
    change_seq: u64,
    entity: EntityPayload,
) -> Record {
    wrap(
        &RecordBody {
            record_kind: RecordKind::Entity,
            source_id: source_id.into(),
            revision: revision.into(),
            revision_seq,
            work_id: "work-1".into(),
            assertion: Assertion::Observed,
            source_refs: vec![],
            data: RecordData::Entity { entity },
        },
        change_seq,
    )
}

fn link_record(
    source_id: &str,
    change_seq: u64,
    relation: Relation,
    from: RevisionRef,
    to: RevisionRef,
) -> Record {
    wrap(
        &RecordBody {
            record_kind: RecordKind::Link,
            source_id: source_id.into(),
            revision: "rev-1".into(),
            revision_seq: 1,
            work_id: "work-1".into(),
            assertion: Assertion::SourceClaim,
            source_refs: vec![SourceRef {
                artifact_id: "art-1".into(),
                sha256: sha256(b"payload"),
                locator: Locator::ByteRange { start: 0, end: 7 },
            }],
            data: RecordData::Link { relation, from, to },
        },
        change_seq,
    )
}

/// Synthetic full export pinned at snapshot_seq 10 with retained history
/// from change_seq 4. Covers the R1 fixture cases: a failed and a passed
/// repair each bound to a verification, an unverified repair, an
/// unconverged execution, a correcting revision, an unsupported link
/// endpoint declared by a revision gap, a source-unavailable artifact gap
/// and a retention-boundary history gap.
fn pinned_fixture_pages() -> Vec<ExportPage> {
    use EntityPayload::*;
    let r = |id: &str| revision_ref(id, "rev-1");
    let entities_a = vec![
        entity_record(
            "work-1",
            "rev-1",
            1,
            4,
            Work {
                work_id: "work-1".into(),
                version: 1,
                intent: None,
                requirements: vec![r("req-1")],
                constraints: vec![],
                dispatch_source: None,
            },
        ),
        entity_record(
            "exec-1",
            "rev-1",
            1,
            5,
            Execution {
                execution_id: "exec-1".into(),
                work: r("work-1"),
                state: State::Running,
                outcome: None,
                base_head: None,
                result_head: None,
                started_at: None,
                finished_at: None,
            },
        ),
        entity_record(
            "exec-2",
            "rev-1",
            1,
            5,
            Execution {
                execution_id: "exec-2".into(),
                work: r("work-1"),
                state: State::Passed,
                outcome: Some(r("out-1")),
                base_head: Some("head-1".into()),
                result_head: Some("head-3".into()),
                started_at: None,
                finished_at: None,
            },
        ),
        entity_record(
            "round-1",
            "rev-1",
            1,
            6,
            ReviewRound {
                round_id: "round-1".into(),
                execution: r("exec-2"),
                change_id: "chg-1".into(),
                reviewed_head: Some("head-1".into()),
                completeness: Completeness::Complete,
                observation_id: Some("obs-1".into()),
            },
        ),
        entity_record(
            "finding-1",
            "rev-1",
            1,
            7,
            FindingOccurrence {
                occurrence_id: "finding-1".into(),
                source_finding_key: "sfk-1".into(),
                round: r("round-1"),
                reviewed_head: Some("head-1".into()),
                body: Some("finding body".into()),
                disposition: Disposition::Open,
                category: Some("contract-mismatch".into()),
                invariants: vec![r("invariant-1")],
            },
        ),
    ];
    let entities_b = vec![
        entity_record(
            "finding-1",
            "rev-2",
            2,
            8,
            FindingOccurrence {
                occurrence_id: "finding-1".into(),
                source_finding_key: "sfk-1".into(),
                round: r("round-1"),
                reviewed_head: Some("head-1".into()),
                body: Some("finding body".into()),
                disposition: Disposition::Resolved,
                category: Some("contract-mismatch".into()),
                invariants: vec![r("invariant-1")],
            },
        ),
        entity_record(
            "repair-1",
            "rev-1",
            1,
            8,
            RepairAttempt {
                attempt_id: "repair-1".into(),
                execution: r("exec-2"),
                round: Some(r("round-1")),
                target_head: Some("head-1".into()),
                result_head: Some("head-2".into()),
                state: State::Failed,
                sequence: Some(1),
            },
        ),
        entity_record(
            "repair-2",
            "rev-1",
            1,
            8,
            RepairAttempt {
                attempt_id: "repair-2".into(),
                execution: r("exec-2"),
                round: Some(r("round-1")),
                target_head: Some("head-1".into()),
                result_head: Some("head-3".into()),
                state: State::Passed,
                sequence: Some(2),
            },
        ),
        entity_record(
            "invariant-1",
            "rev-1",
            1,
            9,
            Invariant {
                invariant_id: "invariant-1".into(),
                text: Some("invariant text".into()),
                category: Some("contract".into()),
                provenance: Provenance::Dispatch,
                source_revision: Some(r("req-1")),
            },
        ),
        entity_record(
            "invocation-1",
            "rev-1",
            1,
            9,
            Invocation {
                invocation_id: "invocation-1".into(),
                execution: r("exec-2"),
                process_attempt_id: "pa-1".into(),
                state: State::Passed,
            },
        ),
        entity_record(
            "out-1",
            "rev-1",
            1,
            9,
            Outcome {
                outcome_id: "out-1".into(),
                execution: r("exec-2"),
                scope: OutcomeScope::Execution,
                state: State::Passed,
                head: Some("head-3".into()),
            },
        ),
        entity_record(
            "repair-3",
            "rev-1",
            1,
            9,
            RepairAttempt {
                attempt_id: "repair-3".into(),
                execution: r("exec-2"),
                round: None,
                target_head: Some("head-1".into()),
                result_head: Some("head-4".into()),
                state: State::Passed,
                sequence: Some(3),
            },
        ),
        entity_record(
            "ver-1",
            "rev-1",
            1,
            9,
            Verification {
                check_id: "ver-1".into(),
                name: "cargo test".into(),
                tested_head: Some("head-2".into()),
                state: State::Failed,
                scope: VerificationScope::Targeted,
                exit_code: Some(1),
            },
        ),
        entity_record(
            "ver-2",
            "rev-1",
            1,
            9,
            Verification {
                check_id: "ver-2".into(),
                name: "cargo test".into(),
                tested_head: Some("head-3".into()),
                state: State::Passed,
                scope: VerificationScope::Targeted,
                exit_code: Some(0),
            },
        ),
    ];
    let links = vec![
        link_record(
            "link-01",
            10,
            Relation::WorkHasExecution,
            r("work-1"),
            r("exec-1"),
        ),
        link_record(
            "link-02",
            10,
            Relation::WorkHasExecution,
            r("work-1"),
            r("exec-2"),
        ),
        link_record(
            "link-03",
            10,
            Relation::ExecutionHasInvocation,
            r("exec-2"),
            r("invocation-1"),
        ),
        link_record(
            "link-04",
            10,
            Relation::ExecutionHasRound,
            r("exec-2"),
            r("round-1"),
        ),
        link_record(
            "link-05",
            10,
            Relation::ExecutionHasRepair,
            r("exec-2"),
            r("repair-1"),
        ),
        link_record(
            "link-06",
            10,
            Relation::ExecutionHasRepair,
            r("exec-2"),
            r("repair-2"),
        ),
        link_record(
            "link-07",
            10,
            Relation::ExecutionHasRepair,
            r("exec-2"),
            r("repair-3"),
        ),
        link_record(
            "link-08",
            10,
            Relation::ExecutionHasOutcome,
            r("exec-2"),
            r("out-1"),
        ),
        link_record(
            "link-09",
            10,
            Relation::RoundHasFinding,
            r("round-1"),
            revision_ref("finding-1", "rev-2"),
        ),
        link_record(
            "link-10",
            10,
            Relation::RoundHasFinding,
            r("round-1"),
            r("finding-9"),
        ),
        link_record(
            "link-11",
            10,
            Relation::RepairAddressesFinding,
            r("repair-1"),
            r("finding-1"),
        ),
        link_record(
            "link-12",
            10,
            Relation::RepairAddressesFinding,
            r("repair-2"),
            revision_ref("finding-1", "rev-2"),
        ),
        link_record(
            "link-13",
            10,
            Relation::VerificationTestsRepair,
            r("ver-1"),
            r("repair-1"),
        ),
        link_record(
            "link-14",
            10,
            Relation::VerificationTestsRepair,
            r("ver-2"),
            r("repair-2"),
        ),
    ];
    let mut unavailable = descriptor();
    unavailable.artifact_id = "art-2".into();
    unavailable.identity.source_id = "obs-2".into();
    unavailable.availability = Availability::Unavailable;

    let mut first = page();
    first.retained_from_seq = 4;
    first.checkpoint = None;
    first.next_cursor = Some("cursor-1".into());
    first.entities = entities_a;
    let mut second = first.clone();
    second.next_cursor = Some("cursor-2".into());
    second.entities = entities_b;
    let mut final_page = page();
    final_page.retained_from_seq = 4;
    final_page.links = links;
    final_page.artifacts = vec![descriptor(), unavailable];
    final_page.gaps = vec![
        Gap {
            code: GapCode::RetentionExpired,
            scope: GapScope::History { before_seq: 4 },
            evidence_class: EvidenceClass::History,
            reason: "history before change 4 was purged".into(),
        },
        Gap {
            code: GapCode::RetentionExpired,
            scope: GapScope::Revision {
                record: r("finding-9"),
            },
            evidence_class: EvidenceClass::Body,
            reason: "finding-9 body was purged".into(),
        },
        Gap {
            code: GapCode::NotRecorded,
            scope: GapScope::Revision {
                record: revision_ref("work-1", "rev-1"),
            },
            evidence_class: EvidenceClass::Intent,
            reason: "dispatch-time spec snapshot was not recorded".into(),
        },
        Gap {
            code: GapCode::SourceUnavailable,
            scope: GapScope::Artifact {
                artifact_id: "art-2".into(),
                sha256: sha256(b"payload"),
            },
            evidence_class: EvidenceClass::Artifact,
            reason: "host observation unavailable".into(),
        },
    ];
    vec![first, second, final_page]
}

#[test]
fn pinned_snapshot_sequence_covers_fixture_cases() {
    let pages = pinned_fixture_pages();
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));

    // The source keeps recording while the consumer is still paging; a
    // post-watermark change must never leak into the pinned sequence.
    let mut leaked = pages[2].clone();
    leaked
        .entities
        .push(wrap(&work_body("work-late", "rev-1", 1), 11));
    assert_eq!(
        validate_page(&request(), &leaked),
        Err(ValidationError::Watermark)
    );

    // Correction: finding-1 is emitted at two revisions.
    assert_eq!(
        pages
            .iter()
            .flat_map(|p| &p.entities)
            .filter(|r| r.source_id == "finding-1")
            .count(),
        2
    );
    // Unverified: no verification_tests_repair link targets repair-3.
    let link_bodies: Vec<RecordBody> = pages
        .iter()
        .flat_map(|p| {
            p.links
                .iter()
                .map(|r| parse_record(r, RecordKind::Link).unwrap())
        })
        .collect();
    assert!(link_bodies.iter().all(|b| match &b.data {
        RecordData::Link {
            relation: Relation::VerificationTestsRepair,
            to,
            ..
        } => to.source_id != "repair-3",
        _ => true,
    }));
    // Unconverged execution, plus retention and source-unavailable gaps.
    let entity_bodies: Vec<RecordBody> = pages
        .iter()
        .flat_map(|p| {
            p.entities
                .iter()
                .map(|r| parse_record(r, RecordKind::Entity).unwrap())
        })
        .collect();
    assert!(entity_bodies.iter().any(|b| matches!(
        &b.data,
        RecordData::Entity {
            entity: EntityPayload::Execution {
                state: State::Running,
                ..
            }
        }
    )));
    let codes: Vec<GapCode> = pages
        .iter()
        .flat_map(|p| p.gaps.iter().map(|g| g.code))
        .collect();
    assert!(codes.contains(&GapCode::RetentionExpired));
    assert!(codes.contains(&GapCode::SourceUnavailable));
}

#[test]
fn sequence_rejects_repeated_descriptor_digest_conflict() {
    let mut pages = pinned_fixture_pages();
    let repeated = pages[2].artifacts[1].clone();
    pages[1].artifacts = vec![repeated];
    pages[2].artifacts[1].sha256 = sha256(b"other");
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::ArtifactDigest)
    );
    assert_eq!(
        SourceError::Invalid(ValidationError::ArtifactDigest)
            .to_rui_error()
            .exit_code(),
        5
    );
}

#[test]
fn sequence_rejects_repeated_descriptor_with_differing_identity_as_schema() {
    let mut pages = pinned_fixture_pages();
    let repeated = pages[2].artifacts[1].clone();
    pages[1].artifacts = vec![repeated];
    pages[2].artifacts[1].identity.revision = "rev-2".into();
    pages[2].artifacts[1].identity.revision_seq = 2;
    pages[2].artifacts[1].sha256 = sha256(b"other");
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn sequence_rejects_endpoint_missing_without_declared_gap() {
    let mut pages = pinned_fixture_pages();
    pages[2].gaps.retain(
        |g| !matches!(&g.scope, GapScope::Revision { record } if record.source_id == "finding-9"),
    );
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::UnresolvedEndpoint)
    );
}

#[test]
fn sequence_rejects_snapshot_drift_or_early_checkpoint() {
    let mut pages = pinned_fixture_pages();
    pages[1].snapshot_seq = 11;
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::Watermark)
    );

    let mut pages = pinned_fixture_pages();
    pages[0].next_cursor = None;
    pages[0].checkpoint = Some("ckpt-early".into());
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::PageTokens)
    );
}

#[test]
fn sequence_accepts_revision_gap_on_emitted_record_with_absent_evidence() {
    let mut pages = pinned_fixture_pages();
    // work-1@rev-1 carries intent: null; the fixture declares the exact
    // intent gap the frozen protocol requires, which legitimately names
    // the emitted record.
    // finding-1@rev-2 rewritten with body: null requires a body gap.
    let record = pages[1]
        .entities
        .iter_mut()
        .find(|r| r.source_id == "finding-1" && r.revision == "rev-2")
        .unwrap();
    let mut body: RecordBody = serde_json::from_str(&record.body_json).unwrap();
    let RecordData::Entity { entity } = &mut body.data else {
        panic!("expected entity record")
    };
    let EntityPayload::FindingOccurrence {
        body: finding_body, ..
    } = entity
    else {
        panic!("expected finding occurrence")
    };
    *finding_body = None;
    let body_json = serde_json::to_string(&body).unwrap();
    record.body_sha256 = sha256(body_json.as_bytes());
    record.body_json = body_json;
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-2"),
        },
        evidence_class: EvidenceClass::Body,
        reason: "finding body text is not retained".into(),
    });
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));
}

#[test]
fn sequence_accepts_declared_gaps_on_emitted_records() {
    // Producer-declared coverage on an emitted record is legal in any
    // evidence class: the frozen contract is one-directional and does not
    // forbid a gap naming evidence the record verifiably carries (#79).
    // finding-1@rev-1 is emitted with a non-null body; the live taisan
    // export declares both a body and a relation gap on such a revision.
    let mut pages = pinned_fixture_pages();
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-1"),
        },
        evidence_class: EvidenceClass::Body,
        reason: "the sealed occurrence records no severity classification".into(),
    });
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-1"),
        },
        evidence_class: EvidenceClass::Relation,
        reason: "no invariant binding is recorded for finding occurrences".into(),
    });
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));

    // An intent gap on an emitted finding is equally legal, as is a body
    // gap on the work record whose payload has no body field at all.
    let mut pages = pinned_fixture_pages();
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-1"),
        },
        evidence_class: EvidenceClass::Intent,
        reason: "producer-declared coverage".into(),
    });
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("work-1", "rev-1"),
        },
        evidence_class: EvidenceClass::Body,
        reason: "producer-declared coverage".into(),
    });
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));
}

#[test]
fn sequence_rejects_duplicate_revision() {
    let mut pages = pinned_fixture_pages();
    let duplicated = pages[0].entities[0].clone();
    pages[2].entities.push(duplicated);
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::DuplicateRevision)
    );
}

#[test]
fn sequence_requires_body_gap_for_null_finding_body() {
    // finding-1@rev-2 rewritten with body: null must carry an exact
    // revision body gap somewhere in the sequence; the consumer does not
    // synthesize missing producer evidence.
    let mut pages = pinned_fixture_pages();
    let record = pages[1]
        .entities
        .iter_mut()
        .find(|r| r.source_id == "finding-1" && r.revision == "rev-2")
        .unwrap();
    let mut body: RecordBody = serde_json::from_str(&record.body_json).unwrap();
    let RecordData::Entity { entity } = &mut body.data else {
        panic!("expected entity record")
    };
    let EntityPayload::FindingOccurrence {
        body: finding_body, ..
    } = entity
    else {
        panic!("expected finding occurrence")
    };
    *finding_body = None;
    let body_json = serde_json::to_string(&body).unwrap();
    record.body_sha256 = sha256(body_json.as_bytes());
    record.body_json = body_json;

    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::InvalidField)
    );

    // A body gap on a different revision does not satisfy the requirement.
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-1"),
        },
        evidence_class: EvidenceClass::Body,
        reason: "names the wrong revision".into(),
    });
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::InvalidField)
    );

    // The wrong evidence class on the exact revision does not satisfy it.
    pages[2].gaps.pop();
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-2"),
        },
        evidence_class: EvidenceClass::Intent,
        reason: "names the wrong evidence class".into(),
    });
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::InvalidField)
    );

    // The exact revision body gap — on a later page than the record —
    // satisfies it.
    pages[2].gaps.pop();
    pages[2].gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: revision_ref("finding-1", "rev-2"),
        },
        evidence_class: EvidenceClass::Body,
        reason: "finding body text is not retained".into(),
    });
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));
}

#[test]
fn sequence_requires_intent_gap_for_null_work_intent() {
    // work-1@rev-1 emits intent: null and the fixture declares the exact
    // revision intent gap on the final page; removing it must fail.
    let mut pages = pinned_fixture_pages();
    pages[2].gaps.retain(|g| {
        !matches!(
            &g.scope,
            GapScope::Revision { record }
                if record.source_id == "work-1" && record.revision == "rev-1"
        )
    });
    assert_eq!(
        validate_page_sequence(&request(), &pages),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn sequence_accepts_intent_gap_when_work_intent_is_present() {
    // The fixture's declared intent gap on work-1@rev-1 stays legal even
    // when the emitted revision records an intent: declared coverage on
    // an emitted record does not contradict it (#79).
    let mut pages = pinned_fixture_pages();
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));
    let record = pages[0]
        .entities
        .iter_mut()
        .find(|r| r.source_id == "work-1" && r.revision == "rev-1")
        .unwrap();
    let mut body: RecordBody = serde_json::from_str(&record.body_json).unwrap();
    let RecordData::Entity { entity } = &mut body.data else {
        panic!("expected entity record")
    };
    let EntityPayload::Work { intent, .. } = entity else {
        panic!("expected work payload")
    };
    *intent = Some("retained intent".into());
    let body_json = serde_json::to_string(&body).unwrap();
    record.body_sha256 = sha256(body_json.as_bytes());
    record.body_json = body_json;
    assert_eq!(validate_page_sequence(&request(), &pages), Ok(()));
}

#[test]
fn artifact_envelope_rejects_present_or_null_snapshot_fields() {
    let result = serde_json::to_value(ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: descriptor(),
        bytes_written: 7,
    })
    .unwrap();
    // An explicit null is still "carrying the field": the producer must
    // omit `sources`/`as_of` from artifact receipts entirely.
    for key in ["sources", "as_of"] {
        let mut env = artifact_envelope(result.clone());
        env[key] = Value::Null;
        assert_eq!(
            decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()),
            Err(ValidationError::InvalidField),
            "explicit null {key}"
        );
    }
    let mut env = artifact_envelope(result);
    env["sources"] = Value::Null;
    env["as_of"] = Value::Null;
    assert_eq!(
        decode_artifact_envelope(&serde_json::to_vec(&env).unwrap()),
        Err(ValidationError::InvalidField)
    );
}

#[test]
fn error_envelopes_reject_present_or_null_snapshot_fields() {
    let error_envelope = || {
        json!({
            "schema_version": "1",
            "status": "error",
            "command": null,
            "work_id": null,
            "execution_id": null,
            "result": null,
            "reason": {"code": "snapshot_expired", "message": "snapshot gone"},
            "evidence_refs": []
        })
    };
    // Omission is valid for both command kinds.
    let env = error_envelope();
    let raw = serde_json::to_vec(&env).unwrap();
    assert!(decode_export_envelope(&raw).is_ok());
    assert!(decode_artifact_envelope(&raw).is_ok());

    for (key, value) in [
        ("sources", json!(null)),
        ("as_of", json!(null)),
        (
            "sources",
            json!([{"source": "taisan-local", "availability": "known", "observed_unix_seconds": null}]),
        ),
        ("as_of", json!(10)),
    ] {
        let mut env = error_envelope();
        env[key] = value.clone();
        let raw = serde_json::to_vec(&env).unwrap();
        assert_eq!(
            decode_export_envelope(&raw),
            Err(ValidationError::InvalidField),
            "export: {key} = {value}"
        );
        assert_eq!(
            decode_artifact_envelope(&raw),
            Err(ValidationError::InvalidField),
            "artifact: {key} = {value}"
        );
    }
}

#[test]
fn delta_sequence_defers_endpoint_resolution_to_checkpoint_history() {
    let mut pages = pinned_fixture_pages();
    pages[2].gaps.retain(
        |g| !matches!(&g.scope, GapScope::Revision { record } if record.source_id == "finding-9"),
    );
    for p in &mut pages {
        p.after_seq = Some(3);
    }
    let mut req = request();
    req.after = Some("ckpt".into());
    // The finding-9 endpoint may live in retained history preceding the
    // checkpoint, so the wire-level check cannot reject it.
    assert_eq!(validate_page_sequence(&req, &pages), Ok(()));
}
