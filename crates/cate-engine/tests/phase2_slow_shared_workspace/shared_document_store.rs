use super::*;
use cate_client::EditIssue;
use std::collections::BTreeSet;

#[tokio::test]
#[ignore = "gap: shared-document-online-removed-target-residue"]
async fn a_live_peer_removing_a_panel_leaves_one_refusal_without_a_pending_rename() {
    let mut workspace = Workspace::start().await;
    let [panel] = workspace
        .create(&["remove-before-rename"])
        .await
        .try_into()
        .unwrap();
    submit(
        &mut workspace.a,
        Operation::RemovePanel { id: panel.clone() },
    );
    let edit = submit(&mut workspace.b, rename(&panel, "optimistic live rename"));
    assert_eq!(
        projection(&workspace.b).visible().panels[&panel].title,
        "optimistic live rename"
    );
    let owner = synchronized(&mut workspace.a, 2).await;
    assert!(matches!(workspace.b.state(), ReconnectState::Live { .. }));
    timeout(WAIT, async {
        while projection(&workspace.b).confirmed().durable_through != 2 {
            workspace.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    let recovered = projection(&workspace.b);
    assert_eq!(recovered.confirmed(), &owner);
    assert!(!recovered.visible().panels.contains_key(&panel));
    let refused = recovered.pending().cloned().collect::<Vec<_>>();
    if let Some(residue) = refused.first() {
        assert_eq!(residue.id, edit);
        assert!(matches!(
            residue.issue,
            Some(EditIssue::RebaseConflict(_)) | Some(EditIssue::Rejected(_))
        ));
    }
    workspace.finish().await;
    assert!(
        refused.is_empty(),
        "the refused optimistic rename is still in the live pending journal: {refused:?}"
    );
}

#[tokio::test]
async fn two_native_mirrors_converge_after_two_hundred_mixed_edits_and_an_offline_interval() {
    let mut workspace = Workspace::start().await;
    let [shared] = workspace
        .create(&["stable-shared"])
        .await
        .try_into()
        .unwrap();
    let mut random = 7_u32;
    let stack = DockId::new("shared-document").unwrap();
    let mut own_panel = [None, None];
    let mut count = [1, 0];
    let mut total = 1;
    for edit in 0..200 {
        if edit == 101 {
            workspace.b.stop();
            assert!(matches!(workspace.b.state(), ReconnectState::Stopped));
        }
        if edit == 151 {
            let queued = projection(&workspace.b).pending().count() as u64;
            assert!(queued > 0);
            let online = synchronized(&mut workspace.a, total - queued).await;
            assert_eq!(
                online.document,
                workspace.running.owner.snapshot().await.unwrap().document
            );
            workspace.b.retry().unwrap();
            workspace.converge(total).await;
        }

        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let client_index = ((random >> 31) & 1) as usize;
        let disposable = &mut own_panel[client_index];
        let operation = match (random >> 12) % 4 {
            0 if disposable.is_none() => {
                let id = PanelId::new(format!("random-panel-{edit}")).unwrap();
                *disposable = Some(id.clone());
                terminal_at(
                    &id,
                    PlacementTarget::Tab {
                        stack: stack.clone(),
                        index: 0,
                    },
                )
            }
            1 if disposable.is_some() => Operation::RemovePanel {
                id: disposable.take().unwrap(),
            },
            2 if disposable.is_some() => {
                rename(disposable.as_ref().unwrap(), format!("local-{edit}"))
            }
            _ => rename(&shared, format!("shared-{edit}")),
        };
        let client = if client_index == 0 {
            &mut workspace.a
        } else {
            &mut workspace.b
        };
        submit(client, operation);
        count[client_index] += 1;
        total += 1;
        if !matches!(workspace.b.state(), ReconnectState::Stopped) && (edit % 8 == 7 || edit == 100)
        {
            workspace.converge(total).await;
        }
    }
    let settled = workspace.converge(201).await;
    assert_eq!(
        settled.client_counters[workspace.a.session().core().client()],
        count[0]
    );
    assert_eq!(
        settled.client_counters[workspace.b.session().core().client()],
        count[1]
    );
    let mut expected = BTreeSet::from([shared]);
    expected.extend(own_panel.into_iter().flatten());
    assert_eq!(
        settled.document.panels.into_keys().collect::<BTreeSet<_>>(),
        expected
    );
    workspace.finish().await;
}

#[tokio::test]
async fn a_native_mirror_undoes_redoes_and_removes_its_own_confirmed_work_in_order() {
    let mut workspace = Workspace::start().await;
    let panel = PanelId::new("own-stateless").unwrap();
    let Operation::CreatePanel {
        id,
        panel: mut record,
        target,
    } = terminal_at(
        &panel,
        PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("undo-order").unwrap(),
        },
    )
    else {
        unreachable!();
    };
    record.kind = PanelKind::Surface;
    submit(
        &mut workspace.a,
        Operation::CreatePanel {
            id,
            panel: record,
            target,
        },
    );
    let original = workspace.converge(1).await.document.panels[&panel]
        .title
        .clone();
    submit(&mut workspace.a, rename(&panel, "edited title"));
    workspace.converge(2).await;
    workspace
        .a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    assert_eq!(
        projection(&workspace.a).visible().panels[&panel].title,
        original
    );
    assert_eq!(
        workspace.converge(3).await.document.panels[&panel].title,
        original
    );
    workspace
        .a
        .submit_layout_history(LayoutHistoryDirection::Redo)
        .unwrap();
    assert_eq!(
        workspace.converge(4).await.document.panels[&panel].title,
        "edited title"
    );
    workspace
        .a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    assert_eq!(
        workspace.converge(5).await.document.panels[&panel].title,
        original
    );
    workspace
        .a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    assert!(
        !workspace
            .converge(6)
            .await
            .document
            .panels
            .contains_key(&panel)
    );
    assert!(!projection(&workspace.a).available_layout_history().can_undo);
    workspace.finish().await;
}

#[tokio::test]
async fn a_grouped_native_undo_skips_a_peer_removal_and_restores_the_surviving_title() {
    let mut workspace = Workspace::start().await;
    let [removed, kept] = workspace
        .create(&["gone", "kept"])
        .await
        .try_into()
        .unwrap();
    let original = projection(&workspace.a).confirmed().document.panels[&kept]
        .title
        .clone();
    workspace
        .a
        .submit(Batch {
            operations: vec![
                rename(&removed, "obsolete local"),
                rename(&kept, "valid local"),
            ],
            discard: Default::default(),
        })
        .unwrap();
    workspace.converge(2).await;
    submit(
        &mut workspace.b,
        Operation::RemovePanel {
            id: removed.clone(),
        },
    );
    workspace.converge(3).await;
    workspace
        .a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    let restored = workspace.converge(4).await;
    assert_eq!(restored.document.panels[&kept].title, original);
    assert!(!restored.document.panels.contains_key(&removed));
    workspace.finish().await;
}

#[tokio::test]
#[ignore = "gap: shared-document-all-retired-undo-sends-noop"]
async fn undo_with_no_remaining_targets_consumes_no_runtime_revision() {
    let mut workspace = Workspace::start().await;
    let [panel] = workspace
        .create(&["all-targets-gone"])
        .await
        .try_into()
        .unwrap();
    submit(&mut workspace.a, rename(&panel, "local rename"));
    workspace.converge(2).await;
    submit(&mut workspace.b, Operation::RemovePanel { id: panel });
    let prior = workspace.converge(3).await;
    let intent = workspace
        .a
        .submit_layout_history(LayoutHistoryDirection::Undo);
    let revision = if intent.is_ok() {
        let recorded = workspace.converge(4).await;
        assert_eq!(recorded.document, prior.document);
        recorded.sequence
    } else {
        workspace.running.owner.snapshot().await.unwrap().sequence
    };
    assert!(!projection(&workspace.a).available_layout_history().can_undo);
    workspace.finish().await;
    assert_eq!(
        revision, prior.sequence,
        "undo for an entirely retired target must not consume a document revision"
    );
}
