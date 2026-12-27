use std::path::PathBuf;
use std::time::Duration;

use localscribe_desktop_lib::grant::{GrantManager, GrantPurpose};
use localscribe_protocol::{ErrorCode, ExportFormat};

fn temp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("localscribe-grant-tests");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir.join(name)
}

#[test]
fn grant_is_single_use_and_rejected_after_consumption() {
    let path = temp_path("export-one.md");
    std::fs::write(&path, "x").expect("write target");
    let grants = GrantManager::new();
    let issued = grants
        .issue(
            "main",
            GrantPurpose::Export,
            Some(ExportFormat::Markdown),
            path.clone(),
        )
        .expect("issue");
    assert_eq!(issued.display_name, "export-one.md");
    assert!(issued.exists);
    assert_eq!(grants.len(), 1);

    let token = grants
        .consume(&issued.grant_id, "main", GrantPurpose::Export)
        .expect("first consume");
    assert_eq!(token.path, path);
    assert_eq!(token.format, Some(ExportFormat::Markdown));
    assert!(grants.is_empty());

    let second = grants
        .consume(&issued.grant_id, "main", GrantPurpose::Export)
        .expect_err("second consume must fail");
    assert_eq!(second.code, ErrorCode::GrantInvalid);
}

#[test]
fn grant_rejects_wrong_window_and_wrong_purpose_without_consuming() {
    let grants = GrantManager::new();
    let issued = grants
        .issue(
            "main",
            GrantPurpose::Export,
            Some(ExportFormat::Txt),
            temp_path("wrong-window.txt"),
        )
        .expect("issue");

    assert_eq!(
        grants
            .consume(&issued.grant_id, "other", GrantPurpose::Export)
            .expect_err("wrong window")
            .code,
        ErrorCode::GrantInvalid
    );
    assert_eq!(
        grants
            .consume(&issued.grant_id, "main", GrantPurpose::ModelSourceArchive)
            .expect_err("wrong purpose")
            .code,
        ErrorCode::GrantInvalid
    );
    assert_eq!(
        grants
            .consume_model_source(&issued.grant_id, "main")
            .expect_err("export grant cannot be a model source")
            .code,
        ErrorCode::GrantInvalid
    );
    assert!(grants.consume(&issued.grant_id, "main", GrantPurpose::Export).is_ok());
}

#[test]
fn restored_grant_can_be_reused_for_overwrite_confirmation() {
    let grants = GrantManager::new();
    let issued = grants
        .issue(
            "main",
            GrantPurpose::Export,
            Some(ExportFormat::Json),
            temp_path("overwrite.json"),
        )
        .expect("issue");

    let token = grants
        .consume(&issued.grant_id, "main", GrantPurpose::Export)
        .expect("consume");
    grants.restore(token);
    assert_eq!(grants.len(), 1);

    let again = grants
        .consume(&issued.grant_id, "main", GrantPurpose::Export)
        .expect("restored grant is consumable");
    assert_eq!(again.grant_id, issued.grant_id);
    assert!(grants.is_empty());
}

#[test]
fn expired_grant_is_removed_and_rejected() {
    let grants = GrantManager::new();
    let issued = grants
        .issue_with_ttl(
            "main",
            GrantPurpose::Export,
            Some(ExportFormat::Srt),
            temp_path("expired.srt"),
            Duration::ZERO,
        )
        .expect("issue");
    let err = grants
        .consume(&issued.grant_id, "main", GrantPurpose::Export)
        .expect_err("expired grant");
    assert_eq!(err.code, ErrorCode::GrantInvalid);
    assert!(grants.is_empty());
}

#[test]
fn model_source_grants_accept_archive_and_folder_only() {
    let grants = GrantManager::new();
    let archive = grants
        .issue(
            "main",
            GrantPurpose::ModelSourceArchive,
            None,
            temp_path("model.tar.bz2"),
        )
        .expect("issue archive");
    let folder = grants
        .issue(
            "main",
            GrantPurpose::ModelSourceFolder,
            None,
            temp_path("model-dir"),
        )
        .expect("issue folder");

    let token = grants
        .consume_model_source(&archive.grant_id, "main")
        .expect("archive consumed");
    assert_eq!(token.purpose, GrantPurpose::ModelSourceArchive);
    assert_eq!(
        grants
            .consume(&folder.grant_id, "main", GrantPurpose::Export)
            .expect_err("folder grant not export")
            .code,
        ErrorCode::GrantInvalid
    );
    let token = grants
        .consume_model_source(&folder.grant_id, "main")
        .expect("folder consumed");
    assert_eq!(token.purpose, GrantPurpose::ModelSourceFolder);
    assert!(grants.is_empty());
}

#[test]
fn revoke_window_and_revoke_all_drop_pending_grants() {
    let grants = GrantManager::new();
    let main_grant = grants
        .issue(
            "main",
            GrantPurpose::Export,
            Some(ExportFormat::Markdown),
            temp_path("a.md"),
        )
        .expect("issue");
    let secondary = grants
        .issue(
            "secondary",
            GrantPurpose::Export,
            Some(ExportFormat::Markdown),
            temp_path("b.md"),
        )
        .expect("issue");
    assert_eq!(grants.revoke_window("main"), 1);
    assert_eq!(grants.len(), 1);
    assert_eq!(
        grants
            .consume(&main_grant.grant_id, "main", GrantPurpose::Export)
            .expect_err("revoked")
            .code,
        ErrorCode::GrantInvalid
    );
    assert!(grants
        .consume(&secondary.grant_id, "secondary", GrantPurpose::Export)
        .is_ok());

    let c = grants
        .issue(
            "main",
            GrantPurpose::Export,
            Some(ExportFormat::Markdown),
            temp_path("c.md"),
        )
        .expect("issue");
    let d = grants
        .issue(
            "secondary",
            GrantPurpose::Export,
            Some(ExportFormat::Markdown),
            temp_path("d.md"),
        )
        .expect("issue");
    assert!(grants.len() == 2);
    assert_eq!(grants.revoke_all(), 2);
    assert!(grants.is_empty());
    for grant in [c, d] {
        assert_eq!(
            grants
                .consume(&grant.grant_id, "main", GrantPurpose::Export)
                .expect_err("revoked")
                .code,
            ErrorCode::GrantInvalid
        );
    }
}

#[test]
fn rejects_empty_window_or_path() {
    let grants = GrantManager::new();
    assert_eq!(
        grants
            .issue("", GrantPurpose::Export, None, temp_path("x.md"))
            .expect_err("empty window")
            .code,
        ErrorCode::GrantInvalid
    );
    assert_eq!(
        grants
            .issue("main", GrantPurpose::Export, None, PathBuf::new())
            .expect_err("empty path")
            .code,
        ErrorCode::GrantInvalid
    );
    assert!(grants.is_empty());
}
