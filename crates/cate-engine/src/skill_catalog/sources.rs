use cate_foundation::{JsonStore, StoreError, fill_random, prepare_private_directory};
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, skill_rpc as rpc};
use std::{collections::BTreeSet, fmt::Write, fs, io, path::Path};

const MAX_STATE_BYTES: usize = 256 * 1024;

pub(crate) fn call(directory: &Path, call: rpc::Call) -> Reply {
    match call {
        rpc::Call::Sources(()) => reply::<rpc::Sources>(list(directory)),
        rpc::Call::AddSource(spec) => reply::<rpc::AddSource>(add(directory, spec)),
        rpc::Call::RemoveSource(request) => {
            reply::<rpc::RemoveSource>(remove(directory, &request.id))
        }
        _ => Reply::Error(error(
            RpcErrorCode::MethodNotFound,
            "unknown skill source operation",
        )),
    }
}

pub(crate) fn list(directory: &Path) -> Result<rpc::SkillSources, RpcError> {
    SourceStore::open(directory, false)
        .map(|store| store.map_or_else(rpc::SkillSources::default, |store| store.state))
}

fn reply<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| {
            Reply::Error(error(
                RpcErrorCode::Internal,
                "could not encode skill source reply",
            ))
        }),
        Err(error) => Reply::Error(error),
    }
}

struct SourceStore {
    store: JsonStore<rpc::SkillSources>,
    state: rpc::SkillSources,
}

impl SourceStore {
    fn open(directory: &Path, create: bool) -> Result<Option<Self>, RpcError> {
        let directory = directory.join("skills");
        match fs::symlink_metadata(&directory) {
            Ok(_) => {}
            Err(cause) if cause.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(unverified()),
        }
        prepare_private_directory(&directory).map_err(|_| unverified())?;
        let mut store = JsonStore::new(
            &directory.join("sources.json"),
            MAX_STATE_BYTES,
            valid_state,
        )
        .map_err(store_error)?;
        let mut state = store
            .load_strict()
            .map_err(store_error)?
            .unwrap_or_default();
        for source in &mut state.sources {
            let spec = source.spec().normalized().ok_or_else(unverified)?;
            source.repo = spec.repo;
            source.reference = spec.reference;
            source.path = spec.path;
        }
        Ok(Some(Self { store, state }))
    }

    fn save(&mut self) -> Result<(), RpcError> {
        self.store.save(&self.state).map_err(store_error)
    }
}

fn valid_state(state: &rpc::SkillSources) -> bool {
    if state.sources.len() > rpc::MAX_SKILL_SOURCES {
        return false;
    }
    let mut ids = BTreeSet::new();
    let mut repositories = BTreeSet::new();
    state.sources.iter().all(|source| {
        rpc::valid_source_id(&source.id)
            && ids.insert(source.id.to_ascii_lowercase())
            && source
                .spec()
                .normalized()
                .is_some_and(|spec| repositories.insert((spec.repo, spec.path)))
    })
}

fn add(directory: &Path, spec: rpc::SkillSourceSpec) -> Result<rpc::SkillSource, RpcError> {
    let spec = spec.normalized().ok_or_else(|| {
        error(
            RpcErrorCode::InvalidRequest,
            "invalid GitHub repository, ref, or skill subdirectory",
        )
    })?;
    let mut store = SourceStore::open(directory, true)?.ok_or_else(unverified)?;
    if let Some(existing) = store
        .state
        .sources
        .iter()
        .find(|source| source.repo == spec.repo && source.path == spec.path)
    {
        return Ok(existing.clone());
    }
    if store.state.sources.len() >= rpc::MAX_SKILL_SOURCES {
        return Err(error(
            RpcErrorCode::ResourceExhausted,
            "workspace skill source limit reached",
        ));
    }
    let id = source_id().map_err(|_| {
        error(
            RpcErrorCode::Internal,
            "could not generate skill source identity",
        )
    })?;
    let source = rpc::SkillSource {
        id,
        repo: spec.repo,
        reference: spec.reference,
        path: spec.path,
    };
    store.state.sources.push(source.clone());
    store.save()?;
    Ok(source)
}

fn remove(directory: &Path, id: &str) -> Result<bool, RpcError> {
    if !rpc::valid_source_id(id) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid skill source identity",
        ));
    }
    let Some(mut store) = SourceStore::open(directory, false)? else {
        return Ok(false);
    };
    let Some(index) = store
        .state
        .sources
        .iter()
        .position(|source| source.id.eq_ignore_ascii_case(id))
    else {
        return Ok(false);
    };
    store.state.sources.remove(index);
    store.save()?;
    Ok(true)
}

fn source_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    fill_random(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut id = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            id.push('-');
        }
        write!(id, "{byte:02x}").map_err(io::Error::other)?;
    }
    Ok(id)
}

fn store_error(cause: StoreError) -> RpcError {
    match cause {
        StoreError::TooLarge => error(
            RpcErrorCode::ResourceExhausted,
            "workspace skill source registry exceeds its limit",
        ),
        StoreError::DurabilityUnknown(_) => error(
            RpcErrorCode::Internal,
            "skill source publication could not be confirmed",
        ),
        _ => unverified(),
    }
}

fn unverified() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "workspace skill source registry could not be verified",
    )
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}
