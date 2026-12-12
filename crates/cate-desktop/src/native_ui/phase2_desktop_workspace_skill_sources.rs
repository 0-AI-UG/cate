use super::*;
use cate_protocol::RpcErrorCode;

fn source(id: &str, repo: &str) -> rpc::SkillSource {
    rpc::SkillSource {
        id: id.into(),
        repo: repo.into(),
        reference: None,
        path: None,
    }
}

fn list(view: &mut SkillSources, sources: Vec<rpc::SkillSource>) {
    view.complete(
        Operation::List,
        Ok(SkillSourceResponse::List(rpc::SkillSources { sources })),
    );
}

fn intent(view: &mut SkillSources, action: Action) -> Option<SkillSourceCommand> {
    view.prepare(SkillSourcesIntent::Action {
        generation: view.screen().generation,
        action,
    })
}

#[test]
fn workspace_skill_sources_list_add_and_remove_only_after_confirmation() {
    let first = source("00000000-0000-4000-8000-000000000001", "owner/one");
    let second = source("00000000-0000-4000-8000-000000000002", "owner/two");
    let mut view = SkillSources::default();
    assert!(view.prepare(SkillSourcesIntent::Toggle).is_none());
    list(&mut view, vec![first.clone()]);
    assert_eq!(
        view.screen().sources.as_ref().unwrap().sources,
        std::slice::from_ref(&first)
    );

    let Some(SkillSourceCommand::Add(add)) = intent(
        &mut view,
        Action::Command(SkillSourceCommand::Add(second.spec())),
    ) else {
        panic!("adding a source must dispatch the typed repository");
    };
    assert_eq!(add.repo, "owner/two");
    view.complete(
        Operation::Add(add),
        Ok(SkillSourceResponse::Added(second.clone())),
    );
    assert!(view.reload);
    list(&mut view, vec![first.clone(), second.clone()]);
    assert_eq!(view.screen().notice.as_deref(), Some("Source registered."));
    assert_eq!(view.listed_source(&second.id), Some(&second));

    let remove = Action::Command(SkillSourceCommand::Remove(rpc::RemoveSkillSource {
        id: first.id.clone(),
    }));
    assert!(intent(&mut view, remove.clone()).is_none());
    assert_eq!(view.screen().removal.as_ref(), Some(&first));
    assert!(intent(&mut view, Action::CancelRemoval).is_none());
    assert_eq!(view.listed_source(&first.id), Some(&first));
    assert!(intent(&mut view, remove).is_none());
    let Some(SkillSourceCommand::Remove(remove)) = intent(&mut view, Action::ConfirmRemoval) else {
        panic!("confirmation must dispatch the selected source removal");
    };
    assert_eq!(remove.id, first.id);
    view.complete(Operation::Remove, Ok(SkillSourceResponse::Removed(true)));
    assert!(view.reload);
    list(&mut view, vec![second.clone()]);
    assert_eq!(view.screen().notice.as_deref(), Some("Source removed."));
    assert_eq!(view.screen().sources.as_ref().unwrap().sources, [second]);
}

#[test]
fn workspace_skill_source_add_failure_surfaces_the_runtime_reason() {
    let original = source("00000000-0000-4000-8000-000000000001", "owner/one");
    let request = source("00000000-0000-4000-8000-000000000002", "owner/nope").spec();
    let mut view = SkillSources::default();
    view.prepare(SkillSourcesIntent::Toggle);
    list(&mut view, vec![original.clone()]);
    let Some(SkillSourceCommand::Add(dispatched)) = intent(
        &mut view,
        Action::Command(SkillSourceCommand::Add(request.clone())),
    ) else {
        panic!("the validly formed repository must reach the owning runtime");
    };
    assert_eq!(dispatched, request);
    let error = "Repository access refused: owner/nope";
    view.complete(
        Operation::Add(dispatched),
        Err(RpcError {
            code: RpcErrorCode::Unauthorized,
            message: error.into(),
        }),
    );
    assert_eq!(view.screen().error.as_deref(), Some(error));
    assert!(view.screen().notice.is_none());
    assert!(view.screen().added.is_none());
    assert_eq!(view.screen().sources.as_ref().unwrap().sources, [original]);
}
