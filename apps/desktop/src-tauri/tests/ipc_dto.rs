use localscribe_desktop_lib::commands::{
    ActivateModelReq, AckRenderReq, DeleteSessionReq, EditSegmentReq, ExportSessionReq,
    ExportUnsavedReq, GetChangesReq, GetSnapshotReq, InstallModelReq, InstallModelSourceInput,
    ListSessionsReq, ModelJobReq, ModelSourceKind, PickExportTargetReq, PickModelSourceReq,
    ResumeSessionReq, SelectRevisionReq, SessionOpReq, StartSessionReq, SubscribeReq,
    UnsubscribeReq,
};
use localscribe_protocol::{DeviceChoice, ExportFormat, Precision};

#[test]
fn start_session_request_round_trips_default_and_endpoint_devices() {
    let default_device = StartSessionReq {
        client_id: "client-1".into(),
        request_id: "req-1".into(),
        device: DeviceChoice::DefaultMultimedia,
        model_id: "paraformer-zh".into(),
        precision: Precision::Int8,
        asr_threads: Some(4),
        playback_speed_x100: Some(150),
        title: None,
    };
    let value = serde_json::to_value(&default_device).expect("serialize");
    assert_eq!(value["device"], serde_json::json!({"kind": "default_multimedia"}));
    assert_eq!(value["precision"], "int8");
    let back: StartSessionReq = serde_json::from_value(value).expect("deserialize");
    assert_eq!(format!("{back:?}"), format!("{default_device:?}"));

    let endpoint: StartSessionReq = serde_json::from_str(
        r#"{
            "client_id": "c",
            "request_id": "r",
            "device": {"kind": "endpoint", "id": "render-0"},
            "model_id": "m",
            "precision": "fp32",
            "title": "Meeting"
        }"#,
    )
    .expect("endpoint device");
    assert_eq!(
        endpoint.device,
        DeviceChoice::Endpoint { id: "render-0".into() }
    );
    assert_eq!(endpoint.asr_threads, None);
    assert_eq!(endpoint.title.as_deref(), Some("Meeting"));
}

#[test]
fn install_model_source_uses_kind_tag() {
    let official = InstallModelSourceInput::Official;
    assert_eq!(
        serde_json::to_value(&official).expect("official"),
        serde_json::json!({"kind": "official"})
    );
    assert_eq!(
        serde_json::to_value(InstallModelSourceInput::HfMirror).expect("mirror"),
        serde_json::json!({"kind": "hf_mirror"})
    );
    assert_eq!(
        serde_json::to_value(InstallModelSourceInput::CustomHttps {
            base_url: "https://mirror.example/models".into()
        })
        .expect("https"),
        serde_json::json!({"kind": "custom_https", "base_url": "https://mirror.example/models"})
    );
    assert_eq!(
        serde_json::to_value(InstallModelSourceInput::Grant {
            grant_id: "g-1".into()
        })
        .expect("grant"),
        serde_json::json!({"kind": "grant", "grant_id": "g-1"})
    );

    let req: InstallModelReq = serde_json::from_str(
        r#"{"model_id":"paraformer-zh","precision":"int8","source":{"kind":"grant","grant_id":"g-1"}}"#,
    )
    .expect("install req");
    assert_eq!(req.model_id, "paraformer-zh");
    assert_eq!(req.precision, Precision::Int8);
    match req.source {
        InstallModelSourceInput::Grant { grant_id } => assert_eq!(grant_id, "g-1"),
        other => panic!("unexpected source: {other:?}"),
    }
}

#[test]
fn seq_fields_accept_decimal_strings_and_serialize_as_strings() {
    let changes: GetChangesReq =
        serde_json::from_str(r#"{"session_id":"s","after_seq":"9007199254740993"}"#)
            .expect("string seq");
    assert_eq!(changes.after_seq, 9_007_199_254_740_993);
    let serialized = serde_json::to_value(GetChangesReq {
        session_id: "s".into(),
        after_seq: 42,
        limit: Some(10),
    })
    .expect("serialize");
    assert_eq!(serialized["after_seq"], "42");
    assert_eq!(serialized["limit"], 10);

    let edit: EditSegmentReq = serde_json::from_str(
        r#"{"session_id":"s","segment_id":"g","base_rev":2,"expected_selection_seq":"7","text":"t","op_id":"o"}"#,
    )
    .expect("edit string seq");
    assert_eq!(edit.expected_selection_seq, 7);
    let restored: SelectRevisionReq = serde_json::from_str(
        r#"{"session_id":"s","segment_id":"g","target_rev":1,"expected_selection_seq":8,"op_id":"o"}"#,
    )
    .expect("select numeric seq");
    assert_eq!(restored.expected_selection_seq, 8);

    let snapshot: GetSnapshotReq = serde_json::from_str(
        r#"{"session_id":"s","before_cursor":null,"limit":20,"as_of_seq":"33"}"#,
    )
    .expect("snapshot seq");
    assert_eq!(snapshot.as_of_seq, Some(33));
    let snapshot_none: GetSnapshotReq =
        serde_json::from_str(r#"{"session_id":"s","before_cursor":null}"#).expect("no as_of");
    assert_eq!(snapshot_none.as_of_seq, None);

    let delete: DeleteSessionReq =
        serde_json::from_str(r#"{"session_id":"s","expected_last_seq":"12"}"#).expect("delete");
    assert_eq!(delete.expected_last_seq, Some(12));
    let delete_missing: DeleteSessionReq =
        serde_json::from_str(r#"{"session_id":"s"}"#).expect("delete default");
    assert_eq!(delete_missing.expected_last_seq, None);
}

#[test]
fn other_ipc_requests_round_trip_snake_case() {
    let subscribe = SubscribeReq {
        client_id: "c".into(),
        session_id: None,
    };
    assert_eq!(
        serde_json::to_value(&subscribe).expect("subscribe"),
        serde_json::json!({"client_id": "c", "session_id": null})
    );

    let op = SessionOpReq {
        client_id: "c".into(),
        request_id: "r".into(),
        session_id: "s".into(),
        generation: 3,
    };
    assert_eq!(
        serde_json::to_value(&op).expect("op"),
        serde_json::json!({
            "client_id": "c",
            "request_id": "r",
            "session_id": "s",
            "generation": 3
        })
    );

    let resumed: ResumeSessionReq = serde_json::from_str(
        r#"{"client_id":"c","request_id":"r","session_id":"s","generation":2,"device":null}"#,
    )
    .expect("resume");
    assert_eq!(resumed.device, None);

    let export: ExportSessionReq = serde_json::from_str(
        r#"{"session_id":"s","format":"markdown","grant_id":"g","expected_last_seq":"5","overwrite_confirmed":false}"#,
    )
    .expect("export");
    assert_eq!(export.format, ExportFormat::Markdown);
    assert_eq!(export.expected_last_seq, Some(5));
    assert!(!export.overwrite_confirmed);

    let pick = PickExportTargetReq {
        format: ExportFormat::Srt,
        default_name: Some("meeting.srt".into()),
    };
    let pick_json = serde_json::to_value(&pick).expect("pick");
    assert_eq!(pick_json["format"], "srt");
    assert_eq!(pick_json["default_name"], "meeting.srt");

    assert_eq!(
        serde_json::to_value(PickModelSourceReq {
            kind: ModelSourceKind::Archive
        })
        .expect("pick source"),
        serde_json::json!({"kind": "archive"})
    );
    assert_eq!(
        serde_json::to_value(PickModelSourceReq {
            kind: ModelSourceKind::Folder
        })
        .expect("pick folder"),
        serde_json::json!({"kind": "folder"})
    );

    let activate: ActivateModelReq = serde_json::from_str(
        r#"{"model_id":"m","version":"1","precision":"fp32"}"#,
    )
    .expect("activate");
    assert_eq!(activate.precision, Precision::Fp32);

    let unsaved = ExportUnsavedReq {
        grant_id: "g".into(),
        overwrite_confirmed: true,
    };
    assert_eq!(
        serde_json::to_value(&unsaved).expect("unsaved"),
        serde_json::json!({"grant_id": "g", "overwrite_confirmed": true})
    );

    let ack = AckRenderReq {
        session_id: "s".into(),
        generation: 1,
        segment_id: "g".into(),
        update: 9,
    };
    assert_eq!(ack.update, 9);
    assert_eq!(
        serde_json::to_value(&ack).expect("ack"),
        serde_json::json!({"session_id":"s","generation":1,"segment_id":"g","update":9})
    );

    assert_eq!(
        serde_json::to_value(UnsubscribeReq {
            subscription_id: "sub".into()
        })
        .expect("unsubscribe"),
        serde_json::json!({"subscription_id": "sub"})
    );
    assert_eq!(
        serde_json::to_value(ModelJobReq { job_id: "j".into() }).expect("job"),
        serde_json::json!({"job_id": "j"})
    );
    assert_eq!(
        serde_json::to_value(ListSessionsReq {
            cursor: None,
            limit: None,
            query: None,
        })
        .expect("list"),
        serde_json::json!({"cursor": null, "limit": null, "query": null})
    );
}
