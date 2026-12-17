//! Unit tests for the tiered sync preview drawer state machine & diff cache.

use std::path::PathBuf;

use zenpie_agent::{
    ChangeGroup, ChangeKind, DYNAMIC_SKILLS_ROUTER_NAME, FileChange, LoadedFileDiff, Preview,
    SKILL_MANIFEST,
};

use crate::ui::state::DiffKind;
use crate::ui::state::preview_cache::{
    AgentPreviewState, FileDiffLoadState, format_change_size_summary,
};

fn disk_skill_file(
    skill: &str,
    rel_path: &str,
    dynamic: bool,
    existed: bool,
    exists_after: bool,
    before_bytes: u64,
    after_bytes: u64,
) -> FileChange {
    let path = if dynamic {
        format!("~/.tool/skills/{DYNAMIC_SKILLS_ROUTER_NAME}/.skills/{skill}/{rel_path}")
    } else {
        format!("~/.tool/skills/{skill}/{rel_path}")
    };
    FileChange {
        path: path.clone(),
        real: PathBuf::from(&path),
        before: None,
        after: None,
        before_sha256: existed.then(|| format!("before-{skill}-{rel_path}")),
        after_sha256: exists_after.then(|| format!("after-{skill}-{rel_path}")),
        before_bytes,
        after_bytes,
        source_real: exists_after
            .then(|| PathBuf::from(format!("/data/skills/{skill}/{rel_path}"))),
        group: ChangeGroup::Skill {
            skill: skill.to_string(),
            rel_path: rel_path.to_string(),
            dynamic,
            is_manifest: false,
        },
        is_binary: false,
    }
}

#[test]
fn preview_state_partitions_core_configs_and_collapsed_skill_bundles() {
    let mut router_manifest = FileChange::inline(
        format!("~/.tool/skills/{DYNAMIC_SKILLS_ROUTER_NAME}/{SKILL_MANIFEST}"),
        format!("/tmp/skills/{DYNAMIC_SKILLS_ROUTER_NAME}/{SKILL_MANIFEST}"),
        None,
        Some("{\"owner\":\"test\"}\n".into()),
    );
    router_manifest.group = ChangeGroup::Skill {
        skill: DYNAMIC_SKILLS_ROUTER_NAME.into(),
        rel_path: SKILL_MANIFEST.into(),
        dynamic: true,
        is_manifest: true,
    };

    let preview = Preview {
        agent: "agent-test".into(),
        digest: "sha256:tier-test".into(),
        keychain: Vec::new(),
        changes: vec![
            FileChange::inline(
                "~/.tool/config.toml",
                "/tmp/config.toml",
                Some("model = \"a\"\n".into()),
                Some("model = \"b\"\n".into()),
            ),
            FileChange::inline(
                format!("~/.tool/skills/{DYNAMIC_SKILLS_ROUTER_NAME}/SKILL.md"),
                "/tmp/skills/zenpie-skills/SKILL.md",
                None,
                Some("# Router\n- pdf\n".into()),
            ),
            disk_skill_file("pdf", "SKILL.md", true, false, true, 0, 2_048),
            disk_skill_file("pdf", "scripts/extract.py", true, false, true, 0, 4_096),
            disk_skill_file("rust-review", "SKILL.md", false, true, true, 1_024, 1_536),
            disk_skill_file("old-skill", "SKILL.md", false, true, false, 3_072, 0),
            router_manifest,
        ],
    };

    let state = AgentPreviewState::new("agent-test".into(), preview);
    assert_eq!(state.config_items.len(), 2);
    assert!(matches!(
        state.config_items[0].diff,
        FileDiffLoadState::Ready(ref d) if d.added_count == 1 && d.removed_count == 1
    ));
    assert!(matches!(
        state.config_items[1].diff,
        FileDiffLoadState::Ready(ref d) if d.added_count == 2 && d.removed_count == 0
    ));

    // Internal router manifest-only summary is omitted when real changes exist.
    assert_eq!(state.skill_bundles.len(), 3);
    assert_eq!(state.total_skill_file_count(), 4);
    assert!(state.expanded_skills.is_empty());
    assert!(state.expanded_files.is_empty());
    assert!(state.skill_file_diffs.is_empty());

    assert_eq!(state.skill_bundles[0].skill, "pdf");
    assert!(state.skill_bundles[0].dynamic);
    assert_eq!(state.skill_bundles[0].kind, ChangeKind::Create);
    assert_eq!(state.skill_bundles[0].file_count, 2);
    assert_eq!(state.skill_bundles[0].total_after_bytes, 6_144);

    assert_eq!(state.skill_bundles[1].skill, "rust-review");
    assert!(!state.skill_bundles[1].dynamic);
    assert_eq!(state.skill_bundles[1].kind, ChangeKind::Update);

    assert_eq!(state.skill_bundles[2].skill, "old-skill");
    assert_eq!(state.skill_bundles[2].kind, ChangeKind::Delete);
    assert_eq!(state.skill_bundles[2].total_before_bytes, 3_072);
}

#[test]
fn router_manifest_only_preview_remains_visible_when_sole_change() {
    let mut router_manifest = FileChange::inline(
        format!("~/.tool/skills/{DYNAMIC_SKILLS_ROUTER_NAME}/{SKILL_MANIFEST}"),
        format!("/tmp/skills/{DYNAMIC_SKILLS_ROUTER_NAME}/{SKILL_MANIFEST}"),
        Some("{\"owner\":\"a\"}\n".into()),
        Some("{\"owner\":\"b\"}\n".into()),
    );
    router_manifest.group = ChangeGroup::Skill {
        skill: DYNAMIC_SKILLS_ROUTER_NAME.into(),
        rel_path: SKILL_MANIFEST.into(),
        dynamic: true,
        is_manifest: true,
    };

    let preview = Preview {
        agent: "agent-test".into(),
        digest: "sha256:manifest-only".into(),
        keychain: Vec::new(),
        changes: vec![router_manifest],
    };

    let state = AgentPreviewState::new("agent-test".into(), preview);
    assert!(!state.is_empty());
    assert!(state.config_items.is_empty());
    assert_eq!(state.skill_bundles.len(), 1);
    assert_eq!(state.skill_bundles[0].files.len(), 1);
    assert_eq!(state.skill_bundles[0].files[0].rel_path, SKILL_MANIFEST);
}

#[test]
fn skill_file_lazy_load_caches_diff_guards_digest_and_supports_retry() {
    let file = disk_skill_file("pdf", "SKILL.md", true, true, true, 120, 150);
    let path = file.path.clone();
    let preview = Preview {
        agent: "agent-test".into(),
        digest: "sha256:lazy-1".into(),
        keychain: Vec::new(),
        changes: vec![file],
    };

    let mut state = AgentPreviewState::new("agent-test".into(), preview);

    // 1. Expanding triggers a single lazy load request
    let req = state
        .toggle_skill_file(&path)
        .expect("should request on-demand diff");
    assert_eq!(req.0, "sha256:lazy-1");
    assert_eq!(req.1.path, path);
    assert_eq!(
        state.diff_state_for_skill_file(&path),
        Some(&FileDiffLoadState::Loading)
    );

    // 2. Stale digest responses are ignored
    assert!(!state.apply_loaded_file_diff("sha256:stale", &path, Err("should be ignored".into())));
    assert_eq!(
        state.diff_state_for_skill_file(&path),
        Some(&FileDiffLoadState::Loading)
    );

    // 3. Error transitions cleanly and retry re-dispatches
    assert!(state.apply_loaded_file_diff("sha256:lazy-1", &path, Err("disk timeout".into())));
    assert!(matches!(
        state.diff_state_for_skill_file(&path),
        Some(FileDiffLoadState::Error(msg)) if msg == "disk timeout"
    ));

    let retry_req = state
        .retry_file_diff(&path)
        .expect("retry must re-request diff");
    assert_eq!(retry_req.0, "sha256:lazy-1");
    assert_eq!(
        state.diff_state_for_skill_file(&path),
        Some(&FileDiffLoadState::Loading)
    );

    // 4. Success caches precomputed diff lines
    assert!(state.apply_loaded_file_diff(
        "sha256:lazy-1",
        &path,
        Ok(LoadedFileDiff {
            path: path.clone(),
            before: Some("line1\nold\n".into()),
            after: Some("line1\nnew\n".into()),
            is_binary: false,
            truncated: true,
            before_bytes: 120,
            after_bytes: 150,
        })
    ));
    let Some(FileDiffLoadState::Ready(cached)) = state.diff_state_for_skill_file(&path) else {
        panic!("expected cached diff");
    };
    assert!(cached.truncated);
    assert_eq!(cached.added_count, 1);
    assert_eq!(cached.removed_count, 1);
    assert!(
        cached
            .lines
            .iter()
            .any(|l| l.kind == DiffKind::Added && l.text == "new")
    );

    // 5. Collapsing and re-expanding hits cache with zero extra load requests
    assert!(state.toggle_skill_file(&path).is_none());
    assert!(!state.expanded_files.contains(&path));
    assert!(state.toggle_skill_file(&path).is_none());
    assert!(state.expanded_files.contains(&path));
}

#[test]
fn inline_and_binary_skill_files_resolve_without_background_io() {
    let mut inline_file = FileChange::inline(
        "~/.tool/skills/legacy/SKILL.md",
        "/tmp/skills/legacy/SKILL.md",
        None,
        Some("# Legacy Inline Skill\n".into()),
    );
    inline_file.group = ChangeGroup::Skill {
        skill: "legacy".into(),
        rel_path: "SKILL.md".into(),
        dynamic: false,
        is_manifest: false,
    };

    let mut binary_file = disk_skill_file("assets", "logo.png", false, false, true, 0, 12_800);
    binary_file.is_binary = true;

    let inline_path = inline_file.path.clone();
    let binary_path = binary_file.path.clone();

    let preview = Preview {
        agent: "agent-test".into(),
        digest: "sha256:inline-bin".into(),
        keychain: Vec::new(),
        changes: vec![inline_file, binary_file],
    };
    let mut state = AgentPreviewState::new("agent-test".into(), preview);

    assert!(state.toggle_skill_file(&inline_path).is_none());
    assert!(matches!(
        state.diff_state_for_skill_file(&inline_path),
        Some(FileDiffLoadState::Ready(d)) if !d.is_binary && d.added_count == 1
    ));

    assert!(state.toggle_skill_file(&binary_path).is_none());
    assert!(matches!(
        state.diff_state_for_skill_file(&binary_path),
        Some(FileDiffLoadState::Ready(d)) if d.is_binary && d.after_bytes == 12_800
    ));
}

#[test]
fn format_change_size_summary_covers_create_update_and_delete() {
    assert_eq!(
        format_change_size_summary(ChangeKind::Create, 0, 2048),
        "2.0 KiB"
    );
    assert_eq!(
        format_change_size_summary(ChangeKind::Delete, 4096, 0),
        "释放 4.0 KiB"
    );
    assert_eq!(
        format_change_size_summary(ChangeKind::Update, 1024, 1024),
        "1.0 KiB"
    );
    assert_eq!(
        format_change_size_summary(ChangeKind::Update, 1024, 3072),
        "1.0 KiB → 3.0 KiB"
    );
}

#[test]
fn shell_view_wires_preview_lazy_diff_and_apply_commands_end_to_end() {
    use crate::session::{Command, Update};
    use crate::shell::PageId;
    use crate::ui::{ShellView, ThemeMode};

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut shell = ShellView::new(PageId::Agents, ThemeMode::Light, false).with_preview_live();
    shell.live.as_mut().expect("preview live").tx = tx;

    let skill_file = disk_skill_file("pdf", "SKILL.md", true, false, true, 0, 2048);
    let skill_path = skill_file.path.clone();
    let preview = Preview {
        agent: "agent-test".into(),
        digest: "sha256:e2e-drawer".into(),
        keychain: Vec::new(),
        changes: vec![
            FileChange::inline(
                "~/.tool/config.toml",
                "/tmp/config.toml",
                Some("k = 1\n".into()),
                Some("k = 2\n".into()),
            ),
            skill_file,
        ],
    };

    shell.apply_session_update(Update::AgentPreview {
        plugin_id: "agent-test".into(),
        preview,
        intent: crate::session::AgentPreviewIntent::default(),
    });

    shell.handle_agent_action(super::AgentUiAction::TogglePreviewSkill((
        "pdf".into(),
        true,
    )));
    shell.handle_agent_action(super::AgentUiAction::TogglePreviewSkillFile(
        skill_path.clone(),
    ));

    match rx.try_recv().expect("LoadAgentPreviewFileDiff command") {
        Command::LoadAgentPreviewFileDiff { digest, change } => {
            assert_eq!(digest, "sha256:e2e-drawer");
            assert_eq!(change.path, skill_path);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    shell.apply_session_update(Update::AgentPreviewFileDiff {
        digest: "sha256:e2e-drawer".into(),
        path: skill_path.clone(),
        result: Ok(LoadedFileDiff {
            path: skill_path.clone(),
            before: None,
            after: Some("# PDF\n".into()),
            is_binary: false,
            truncated: false,
            before_bytes: 0,
            after_bytes: 6,
        }),
    });

    let st = shell
        .live
        .as_ref()
        .and_then(|l| l.agent_preview.as_ref())
        .expect("preview state");
    assert!(matches!(
        st.diff_state_for_skill_file(&skill_path),
        Some(FileDiffLoadState::Ready(d)) if d.added_count == 1
    ));

    shell.handle_agent_action(super::AgentUiAction::ApplySync {
        plugin_id: "agent-test".into(),
    });
    match rx.try_recv().expect("ApplyAgentSync command") {
        Command::ApplyAgentSync {
            plugin_id, preview, ..
        } => {
            assert_eq!(plugin_id, "agent-test");
            assert_eq!(preview.digest, "sha256:e2e-drawer");
        }
        other => panic!("unexpected command: {other:?}"),
    }

    shell.apply_session_update(Update::AgentSynced {
        plugin_id: "agent-test".into(),
        snapshot: "snap-1".into(),
    });
    assert!(
        shell.live.as_ref().expect("live").agent_preview.is_none(),
        "AgentSynced must close the preview drawer"
    );
}
